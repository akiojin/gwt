//! Disposable byte-bound hints for the machine-local close recovery scan.
use super::{write_atomic, LocalCloseRecoveryFilter, WorkEvent, WorkEventKind};
use crate::{error::Result, timestamp::UtcTimestamp};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    ops::Range,
    path::{Path, PathBuf},
};

const MIN_LEDGER_BYTES: usize = 1024 * 1024;
const ROWS_PER_BLOCK: usize = 128;
const MAX_TERMS: usize = 16;
const MAX_BLOCKS: usize = 16_384;
const MAX_WORK_ID: usize = 256;
const MAX_INDEX_BYTES: usize = 8 * 1024 * 1024;
// Bump when the strict WorkEvent decoder or the summarized predicates change.
const FORMAT: &[u8] = concat!("close-recovery-blocks-v1/", env!("CARGO_PKG_VERSION")).as_bytes();

/// Work ID, whether the kind is Pause/Done/Discard, and the maximum updated_at in this block.
#[derive(Serialize, Deserialize)]
struct Term(String, bool, UtcTimestamp);

#[derive(Serialize, Deserialize)]
struct Block {
    end: usize,
    terms: Option<Vec<Term>>,
}

impl Block {
    fn observe(&mut self, event: &WorkEvent) {
        let Some(terms) = &mut self.terms else { return };
        let lifecycle = is_close_kind(&event.kind);
        if let Some(term) = terms
            .iter_mut()
            .find(|t| t.0 == event.work_item_id && t.1 == lifecycle)
        {
            term.2 = term.2.max(event.updated_at);
        } else if terms.len() < MAX_TERMS && event.work_item_id.len() <= MAX_WORK_ID {
            terms.push(Term(
                event.work_item_id.clone(),
                lifecycle,
                event.updated_at,
            ));
        } else {
            self.terms = None;
        }
    }

    fn may_include(&self, filter: &LocalCloseRecoveryFilter<'_>) -> bool {
        self.terms.as_ref().is_none_or(|terms| {
            terms
                .iter()
                .any(|term| filter.may_include(&term.0, term.1, term.2))
        })
    }
}

pub(super) fn is_close_kind(kind: &WorkEventKind) -> bool {
    matches!(
        kind,
        WorkEventKind::Pause | WorkEventKind::Done | WorkEventKind::Discard
    )
}

#[derive(Default, Serialize, Deserialize)]
struct Index {
    prefix_hash: [u8; 32],
    partial_tail: bool,
    blocks: Vec<Block>,
}

struct Cache {
    path: PathBuf,
    scope: [u8; 32],
}

impl Cache {
    fn new(works: &Path, events: &Path) -> Self {
        let mut hash = Sha256::new();
        hash.update(b"gwt-close-recovery-paths");
        for path in [works, events] {
            let name = path.as_os_str().as_encoded_bytes();
            hash.update((name.len() as u64).to_le_bytes());
            hash.update(name);
        }
        let scope = hash.finalize();
        let path = crate::paths::gwt_cache_dir()
            .join("close-recovery")
            .join(format!("{scope:x}"));
        Self {
            path,
            scope: scope.into(),
        }
    }

    fn checksum(&self, body: &[u8]) -> [u8; 32] {
        Sha256::new()
            .chain_update(FORMAT)
            .chain_update(self.scope)
            .chain_update(body)
            .finalize()
            .into()
    }

    fn load(&self, bytes: &[u8], source_hash: [u8; 32]) -> Option<Index> {
        let meta = fs::symlink_metadata(&self.path).ok()?;
        if !meta.file_type().is_file() || meta.len() > MAX_INDEX_BYTES as u64 {
            return None;
        }
        let file = fs::File::open(&self.path).ok()?;
        let mut encoded = Vec::new();
        file.take(MAX_INDEX_BYTES as u64 + 1)
            .read_to_end(&mut encoded)
            .ok()?;
        if encoded.len() > MAX_INDEX_BYTES {
            return None;
        }
        let (checksum, body) = encoded.split_at_checked(32)?;
        if checksum != self.checksum(body) {
            return None;
        }
        let index: Index = serde_json::from_slice(body).ok()?;
        let end = index.blocks.last()?.end;
        let prefix = bytes.get(..end)?;
        if !prefix.ends_with(b"\n") {
            return None;
        }
        let actual = if end == bytes.len() {
            source_hash
        } else {
            Sha256::digest(prefix).into()
        };
        if actual != index.prefix_hash {
            return None;
        }
        let mut start = 0;
        for block in &index.blocks {
            if block.end <= start || bytes.get(block.end - 1) != Some(&b'\n') {
                return None;
            }
            start = block.end;
        }
        Some(index)
    }

    fn store(&self, index: &Index) {
        let mut encoded = vec![0u8; MAX_INDEX_BYTES];
        let mut body = std::io::Cursor::new(&mut encoded[32..]);
        if serde_json::to_writer(&mut body, index).is_err() {
            return;
        }
        let len = 32 + body.position() as usize;
        encoded.truncate(len);
        let checksum = self.checksum(&encoded[32..]);
        encoded[..32].copy_from_slice(&checksum);
        let _ = write_atomic(&self.path, &encoded);
    }
}

pub(super) fn visit(
    filter: &LocalCloseRecoveryFilter<'_>,
    paths: (&Path, &Path),
    bytes: &[u8],
    source_hash: [u8; 32],
    mut decode: impl FnMut(&[u8]) -> Result<WorkEvent>,
    mut visit: impl FnMut(Range<usize>, WorkEvent),
) -> Result<()> {
    let cache = (bytes.len() >= MIN_LEDGER_BYTES && bytes.ends_with(b"\n"))
        .then(|| Cache::new(paths.0, paths.1));
    let mut index = cache
        .as_ref()
        .and_then(|c| c.load(bytes, source_hash))
        .unwrap_or_default();
    let complete = index.blocks.last().is_some_and(|b| b.end == bytes.len());
    // Extend a verified prefix. Rebuild at most one old partial block, so one-line
    // appends keep the same bounded block layout as an uninterrupted first scan.
    if !complete && index.partial_tail {
        index.blocks.pop();
    }
    let mut start = 0;
    for block in &index.blocks {
        if block.may_include(filter) {
            for line in bytes[start..block.end].split_inclusive(|b| *b == b'\n') {
                let end = start + line.len();
                if !super::trim_ascii_json_line(line).is_empty() {
                    visit(start..end, decode(line)?);
                }
                start = end;
            }
        }
        start = block.end;
    }
    if complete {
        return Ok(());
    }
    let mut rows = 0;
    let mut block = Block {
        end: 0,
        terms: Some(Vec::new()),
    };
    // Never accumulate an unbounded directory of row summaries on unusual input.
    let mut build = cache.is_some();
    for line in bytes[start..].split_inclusive(|b| *b == b'\n') {
        let end = start + line.len();
        if !super::trim_ascii_json_line(line).is_empty() {
            let event = decode(line)?;
            if build {
                block.observe(&event);
            }
            visit(start..end, event);
        }
        start = end;
        if build {
            rows += 1;
            if rows == ROWS_PER_BLOCK || end == bytes.len() {
                block.end = end;
                index.blocks.push(block);
                block = Block {
                    end: 0,
                    terms: Some(Vec::new()),
                };
                index.partial_tail = rows != ROWS_PER_BLOCK;
                rows = 0;
                if index.blocks.len() >= MAX_BLOCKS {
                    build = false;
                    index.blocks.clear();
                }
            }
        }
    }
    if let Some(cache) = cache.filter(|_| build) {
        index.prefix_hash = source_hash;
        cache.store(&index);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persisted_blocks_revalidate_bytes_across_filters_appends_and_tail_repair() {
        let tmp = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(tmp.path());
        let works = tmp.path().join("works.json");
        let ledger = tmp.path().join("work-events-closed.jsonl");
        let at = UtcTimestamp::UNIX_EPOCH;
        let mut inline = WorkEvent::new(WorkEventKind::Update, "archived", at);
        inline.id = "archived-event".into();
        let pause = WorkEvent::new(WorkEventKind::Pause, "active", at);
        let mut record = serde_json::to_vec(&inline).unwrap();
        record.resize(4096, b' ');
        record.push(b'\n');
        let mut bytes = record.repeat(ROWS_PER_BLOCK * 2);
        let mut last = serde_json::to_vec(&pause).unwrap();
        last.push(b'\n');
        bytes.extend(&last);
        let projection = super::super::WorkItemsProjection::empty(at);
        let mut filter = LocalCloseRecoveryFilter::new(&projection).unwrap();
        let run = |filter: &LocalCloseRecoveryFilter<'_>, bytes: &[u8]| {
            let mut reads = 0;
            let mut ids = Vec::new();
            let result = visit(
                filter,
                (&works, &ledger),
                bytes,
                Sha256::digest(bytes).into(),
                |line| {
                    reads += 1;
                    super::super::decode_machine_local_close_event(line)
                },
                |range, event| {
                    if filter.includes(&event) {
                        ids.push((range, event.id));
                    }
                },
            );
            (result.map(|_| ids), reads)
        };

        filter.compacted.insert("archived", at);
        let (initial, reads) = run(&filter, &bytes);
        let initial = initial.unwrap();
        assert_eq!(reads, 257);
        assert_eq!(initial.len(), 1);
        assert_eq!(run(&filter, &bytes).1, 1);
        filter.compacted.clear();
        assert_eq!(run(&filter, &bytes).0.unwrap().len(), 257);
        filter.compacted.insert("archived", at);

        // An unknown kind in a previously skipped block still fails strict decoding.
        let mut invalid = bytes.clone();
        let k = invalid.windows(8).position(|w| w == b"\"update\"").unwrap();
        invalid[k + 1..k + 7].copy_from_slice(b"badxxx");
        assert!(run(&filter, &invalid).0.is_err());
        let mut extended = bytes.clone();
        extended.extend(b"invalid\n");
        assert!(run(&filter, &extended).0.is_err());

        // Tail repair precedes selection. A torn tail drops out; valid JSON without
        // its final newline is included, even when the old prefix is still eligible.
        extended.pop();
        fs::write(&ledger, &extended).unwrap();
        super::super::repair_jsonl_tail(&ledger).unwrap();
        assert_eq!(
            run(&filter, &fs::read(&ledger).unwrap()).0.unwrap(),
            initial
        );
        bytes.extend(&last[..last.len() - 1]);
        fs::write(&ledger, &bytes).unwrap();
        super::super::repair_jsonl_tail(&ledger).unwrap();
        let repaired = fs::read(&ledger).unwrap();
        let (appended, reads) = run(&filter, &repaired);
        assert_eq!(reads, 2);
        assert_eq!(appended.unwrap().len(), 2);

        // An untrusted or old-format artifact never changes which rows are seen.
        let cache = Cache::new(&works, &ledger);
        fs::write(&cache.path, b"old-format").unwrap();
        assert_eq!(run(&filter, &repaired).1, 258);
        let mut corrupted = fs::read(&cache.path).unwrap();
        corrupted[0] ^= 1;
        fs::write(&cache.path, corrupted).unwrap();
        assert_eq!(run(&filter, &repaired).1, 258);
        assert_eq!(run(&filter, &record.repeat(ROWS_PER_BLOCK * 2)).1, 256);
    }
}
