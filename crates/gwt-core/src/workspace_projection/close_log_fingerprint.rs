//! Disposable record of the machine-local close log's last known fingerprint
//! (Issue #8121).
//!
//! Every reader used to hash the whole log, hundreds of megabytes on a busy
//! host, only to learn that nothing changed. The log is append-only, so an
//! append always changes its length: a reader that already hashed it records
//! the length, the modification time and the hash, and an unchanged length
//! and modification time reuse that hash. The record also keeps the SHA-256
//! state at the last line end, so a longer log hashes only the bytes after
//! it: tail repair never touches a terminated line. The fingerprint itself
//! stays the SHA-256 of the whole content, so values recorded earlier remain
//! valid, and a missing or unusable record only costs the full hash it
//! replaces.
use super::persistence::write_atomic;
use sha2::{digest::generic_array::GenericArray, Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Smaller logs hash faster than the record can be consulted.
const MIN_BYTES: u64 = 1024 * 1024;
/// A log modified this recently may change again within one timestamp tick.
const SETTLE: Duration = Duration::from_secs(2);
const TAG: &[u8] = b"gwt-close-log-fingerprint-v3";
const BLOCK: usize = 64;

/// SHA-256 state after the first `at` bytes, a whole number of blocks.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Resume {
    at: u64,
    state: [u32; 8],
}

impl Resume {
    const START: Self = Self {
        at: 0,
        state: [
            0x6a09_e667,
            0xbb67_ae85,
            0x3c6e_f372,
            0xa54f_f53a,
            0x510e_527f,
            0x9b05_688c,
            0x1f83_d9ab,
            0x5be0_cd19,
        ],
    };

    fn absorb(&mut self, blocks: &[u8]) {
        for block in blocks.as_chunks::<BLOCK>().0 {
            sha2::compress256(
                &mut self.state,
                std::slice::from_ref(GenericArray::from_slice(block)),
            );
        }
        self.at += blocks.len() as u64;
    }

    fn finish(mut self, rest: &[u8]) -> [u8; 32] {
        let whole = rest.len() - rest.len() % BLOCK;
        self.absorb(&rest[..whole]);
        let rest = &rest[whole..];
        let bits = (self.at + rest.len() as u64) * 8;
        let mut padded = [0u8; 2 * BLOCK];
        padded[..rest.len()].copy_from_slice(rest);
        padded[rest.len()] = 0x80;
        let end = if rest.len() < BLOCK - 8 {
            BLOCK
        } else {
            2 * BLOCK
        };
        padded[end - 8..end].copy_from_slice(&bits.to_be_bytes());
        self.absorb(&padded[..end]);
        let mut hash = [0u8; 32];
        for (bytes, word) in hash.as_chunks_mut().0.iter_mut().zip(self.state) {
            *bytes = word.to_be_bytes();
        }
        hash
    }

    /// The SHA-256 of the content whose bytes from `self.at` on are `rest`,
    /// with the state to resume from after its last terminated line.
    fn hash(mut self, rest: &[u8]) -> ([u8; 32], Self) {
        let line_end = rest
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |newline| newline + 1);
        let whole = line_end - line_end % BLOCK;
        self.absorb(&rest[..whole]);
        (self.finish(&rest[whole..]), self)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: SystemTime,
}

impl Stamp {
    fn of(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok()?,
        })
    }
}

#[derive(Clone, Copy)]
struct Record {
    stamp: Stamp,
    hash: [u8; 32],
    resume: Resume,
    /// Bytes from the start, ending at a line end, whose rows the intake has
    /// decoded strictly.
    validated: u64,
}

impl Record {
    fn encode(&self, log: &Path) -> Option<Vec<u8>> {
        let modified = self.stamp.modified.duration_since(UNIX_EPOCH).ok()?;
        let mut body = Vec::with_capacity(132);
        body.extend(self.stamp.len.to_le_bytes());
        body.extend(modified.as_secs().to_le_bytes());
        body.extend(modified.subsec_nanos().to_le_bytes());
        body.extend(self.hash);
        body.extend(self.resume.at.to_le_bytes());
        for word in self.resume.state {
            body.extend(word.to_le_bytes());
        }
        body.extend(self.validated.to_le_bytes());
        let checksum = Sha256::new()
            .chain_update(TAG)
            .chain_update(log.as_os_str().as_encoded_bytes())
            .chain_update(&body)
            .finalize();
        body.extend(checksum);
        Some(body)
    }

    fn decode(log: &Path, stored: &[u8]) -> Option<Self> {
        let u64_at = |at: usize| Some(u64::from_le_bytes(stored.get(at..at + 8)?.try_into().ok()?));
        let u32_at = |at: usize| Some(u32::from_le_bytes(stored.get(at..at + 4)?.try_into().ok()?));
        let mut state = [0u32; 8];
        for (index, word) in state.iter_mut().enumerate() {
            *word = u32_at(60 + 4 * index)?;
        }
        let record = Self {
            stamp: Stamp {
                len: u64_at(0)?,
                modified: UNIX_EPOCH.checked_add(Duration::new(u64_at(8)?, u32_at(16)?))?,
            },
            hash: stored.get(20..52)?.try_into().ok()?,
            resume: Resume {
                at: u64_at(52)?,
                state,
            },
            validated: u64_at(92)?,
        };
        let usable = record.validated <= record.stamp.len
            && record.resume.at.is_multiple_of(BLOCK as u64)
            && record.resume.at <= record.stamp.len;
        (usable && record.encode(log)? == stored).then_some(record)
    }
}

type Memo = HashMap<PathBuf, Record>;

static MEMO: Mutex<Option<Memo>> = Mutex::new(None);

struct Records {
    dir: PathBuf,
    min_bytes: u64,
    settle: Duration,
}

impl Records {
    fn shared() -> Self {
        Self {
            dir: crate::paths::gwt_cache_dir().join("close-recovery"),
            min_bytes: MIN_BYTES,
            settle: SETTLE,
        }
    }

    fn file(&self, log: &Path) -> PathBuf {
        let name = Sha256::new()
            .chain_update(TAG)
            .chain_update(log.as_os_str().as_encoded_bytes())
            .finalize();
        self.dir.join(format!("{name:x}.fingerprint"))
    }

    /// The record that describes `stamp`, or one a longer log can resume from.
    fn lookup(&self, log: &Path, stamp: Stamp) -> Option<Record> {
        if stamp.len < self.min_bytes {
            return None;
        }
        let usable = |record: &Record| record.stamp == stamp || record.stamp.len < stamp.len;
        let memo = MEMO
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|memo| memo.get(log).copied());
        memo.filter(usable)
            .or_else(|| Record::decode(log, &fs::read(self.file(log)).ok()?).filter(usable))
    }

    fn exact(&self, log: &Path, stamp: Stamp) -> Option<[u8; 32]> {
        self.lookup(log, stamp)
            .filter(|record| record.stamp == stamp)
            .map(|record| record.hash)
    }

    fn record(&self, log: &Path, record: Record) {
        let settled = SystemTime::now()
            .duration_since(record.stamp.modified)
            .is_ok_and(|age| age >= self.settle);
        if record.stamp.len < self.min_bytes || !settled {
            return;
        }
        MEMO.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert_with(HashMap::new)
            .insert(log.to_path_buf(), record);
        if let Some(encoded) = record.encode(log) {
            let _ = write_atomic(&self.file(log), &encoded);
        }
    }

    /// Hash the log whose bytes from `from.at` on are `rest`, recording the
    /// result when `stamp` describes exactly those bytes.
    fn hash(
        &self,
        log: &Path,
        stamp: Option<Stamp>,
        from: Option<Record>,
        rest: &[u8],
    ) -> [u8; 32] {
        let resume = from.map_or(Resume::START, |record| record.resume);
        let (hash, resume) = resume.hash(rest);
        if let Some(stamp) = stamp {
            self.record(
                log,
                Record {
                    stamp,
                    hash,
                    resume,
                    // Appending leaves the rows decoded so far as they were.
                    validated: from.map_or(0, |record| record.validated),
                },
            );
        }
        hash
    }

    fn exact_record(&self, log: &Path, len: usize) -> Option<Record> {
        let stamp = Stamp::of(log).filter(|stamp| stamp.len == len as u64)?;
        self.lookup(log, stamp)
            .filter(|record| record.stamp == stamp)
    }

    fn validated(&self, log: &Path, len: usize) -> usize {
        self.exact_record(log, len)
            .map_or(0, |record| record.validated as usize)
    }

    /// Note that every row of `content`, the log's current bytes, decoded.
    fn record_validated(&self, log: &Path, content: &[u8]) {
        let validated = content
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |newline| newline + 1) as u64;
        let record = self.exact_record(log, content.len());
        if let Some(record) = record.filter(|record| record.validated != validated) {
            self.record(
                log,
                Record {
                    validated,
                    ..record
                },
            );
        }
    }

    fn read(&self, log: &Path) -> io::Result<(Vec<u8>, [u8; 32])> {
        let before = Stamp::of(log);
        let bytes = fs::read(log)?;
        // Only a read bracketed by one unchanged stamp describes these bytes.
        let stamp = before.filter(|stamp| {
            stamp.len == bytes.len() as u64 && Stamp::of(log).as_ref() == Some(stamp)
        });
        let hash = match stamp.and_then(|stamp| self.lookup(log, stamp)) {
            Some(record) if Some(record.stamp) == stamp => record.hash,
            Some(record) => self.hash(
                log,
                stamp,
                Some(record),
                &bytes[record.resume.at as usize..],
            ),
            None => self.hash(log, stamp, None, &bytes),
        };
        Ok((bytes, hash))
    }

    fn fingerprint(&self, log: &Path) -> io::Result<Option<String>> {
        let Some(stamp) = Stamp::of(log) else {
            return match fs::metadata(log) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error),
                Ok(_) => self.read_text(log),
            };
        };
        if stamp.len == 0 {
            return Ok(None);
        }
        match self.lookup(log, stamp) {
            Some(record) if record.stamp == stamp => Ok(Some(hex(record.hash))),
            Some(record) => {
                let mut rest = Vec::new();
                let mut file = fs::File::open(log)?;
                file.seek(SeekFrom::Start(record.resume.at))?;
                file.read_to_end(&mut rest)?;
                let stamp = Some(stamp).filter(|stamp| {
                    stamp.len == record.resume.at + rest.len() as u64
                        && Stamp::of(log).as_ref() == Some(stamp)
                });
                match stamp {
                    Some(_) => Ok(Some(hex(self.hash(log, stamp, Some(record), &rest)))),
                    // The log changed while its tail was read.
                    None => self.read_text(log),
                }
            }
            None => self.read_text(log),
        }
    }

    fn read_text(&self, log: &Path) -> io::Result<Option<String>> {
        let (bytes, hash) = self.read(log)?;
        std::str::from_utf8(&bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        Ok((!bytes.is_empty()).then(|| hex(hash)))
    }
}

fn hex(hash: [u8; 32]) -> String {
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Fingerprint of the close log at `log`, or `None` when it is missing or
/// empty. A record that matches its current length and modification time is
/// reused without reading; a longer log reads only what follows the record.
pub fn close_log_fingerprint(log: &Path) -> io::Result<Option<String>> {
    Records::shared().fingerprint(log)
}

/// The close log's bytes with their SHA-256.
pub(crate) fn read_close_log(log: &Path) -> io::Result<(Vec<u8>, [u8; 32])> {
    Records::shared().read(log)
}

/// The recorded fingerprint of a `len`-byte capture of the close log, when the
/// log still has the length and modification time that record describes.
pub(crate) fn recorded_close_log_fingerprint(log: &Path, len: usize) -> Option<String> {
    let stamp = Stamp::of(log).filter(|stamp| stamp.len == len as u64)?;
    Records::shared().exact(log, stamp).map(hex)
}

/// How many leading bytes of a `len`-byte capture of the close log hold rows
/// the intake already decoded strictly; zero unless a record describes the
/// log's current length and modification time.
pub(crate) fn validated_close_log_prefix(log: &Path, len: usize) -> usize {
    Records::shared().validated(log, len)
}

/// Record that every row of `content`, a capture of the close log, decoded
/// strictly. Kept only while a record describes exactly that capture.
pub(crate) fn record_close_log_validated(log: &Path, content: &str) {
    Records::shared().record_validated(log, content.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::work_events_intake::content_fingerprint;

    fn forget(log: &Path) {
        if let Some(memo) = MEMO.lock().unwrap().as_mut() {
            memo.remove(log);
        }
    }

    /// Swap in same-length content and restore the modification time: the
    /// only way to observe that an unchanged stamp did not read the log.
    fn swap_keeping_stamp(log: &Path, content: &str) {
        let modified = fs::metadata(log).unwrap().modified().unwrap();
        fs::write(log, content).unwrap();
        fs::File::options()
            .write(true)
            .open(log)
            .unwrap()
            .set_modified(modified)
            .unwrap();
    }

    #[test]
    fn resumed_hashing_equals_the_whole_content_hash() {
        let content = (0..700)
            .map(|index| if index % 37 == 36 { b'\n' } else { index as u8 })
            .collect::<Vec<_>>();
        for len in (0..content.len()).chain([content.len()]) {
            let content = &content[..len];
            let expected: [u8; 32] = Sha256::digest(content).into();
            let (hash, resume) = Resume::START.hash(content);
            assert_eq!(hash, expected, "len {len}");
            assert_eq!(resume.at % BLOCK as u64, 0);
            let line_end = content
                .iter()
                .rposition(|byte| *byte == b'\n')
                .map_or(0, |newline| newline + 1);
            assert!(resume.at as usize <= line_end, "len {len}");
            let (resumed, _) = resume.hash(&content[resume.at as usize..]);
            assert_eq!(resumed, expected, "resumed at {} of {len}", resume.at);
        }
    }

    #[test]
    fn an_unchanged_close_log_reuses_its_recorded_fingerprint() {
        let temp = tempfile::tempdir().unwrap();
        let log = temp.path().join("work-events-closed.jsonl");
        let records = Records {
            dir: temp.path().join("cache"),
            min_bytes: 0,
            settle: Duration::ZERO,
        };
        assert_eq!(records.fingerprint(&log).unwrap(), None);
        fs::write(&log, "").unwrap();
        assert_eq!(records.fingerprint(&log).unwrap(), None);

        let first = "{\"a\":1}\n";
        fs::write(&log, first).unwrap();
        let recorded = content_fingerprint(first);
        assert_eq!(
            records.fingerprint(&log).unwrap().as_deref(),
            Some(recorded.as_str()),
            "the fingerprint stays the SHA-256 of the whole content"
        );

        swap_keeping_stamp(&log, "{\"a\":2}\n");
        assert_eq!(
            records.fingerprint(&log).unwrap().as_deref(),
            Some(recorded.as_str()),
            "an unchanged length and modification time must not read the log"
        );
        forget(&log);
        assert_eq!(
            records.fingerprint(&log).unwrap().as_deref(),
            Some(recorded.as_str()),
            "the record must outlive the process that wrote it"
        );
        assert_eq!(
            records.read(&log).unwrap().1,
            Sha256::digest(first).as_slice()
        );

        let grown = "{\"a\":2}\n{\"b\":3}\n";
        fs::write(&log, grown).unwrap();
        assert_eq!(
            records.fingerprint(&log).unwrap(),
            Some(content_fingerprint(grown)),
            "an append changes the length and the fingerprint"
        );

        // Rewrite the recorded prefix while appending: the result can only
        // match the original prefix if the append hashed nothing but the tail.
        let prefix = format!("{{\"row\":\"{}\"}}\n", "0123456789abcdef".repeat(4)).repeat(3);
        let appended = "{\"b\":3}\n";
        let tail_log = temp.path().join("tail.jsonl");
        fs::write(&tail_log, &prefix).unwrap();
        records.fingerprint(&tail_log).unwrap();
        fs::write(
            &tail_log,
            format!("{}{appended}", prefix.replacen("0123", "XXXX", 1)),
        )
        .unwrap();
        let expected = content_fingerprint(&format!("{prefix}{appended}"));
        assert_eq!(
            records.fingerprint(&tail_log).unwrap().as_deref(),
            Some(expected.as_str()),
            "an append hashes only the bytes after the recorded position"
        );
        fs::write(&tail_log, &prefix[..prefix.len() / 2]).unwrap();
        assert_eq!(
            records.fingerprint(&tail_log).unwrap(),
            Some(content_fingerprint(&prefix[..prefix.len() / 2])),
            "a log shorter than its record is hashed in full"
        );

        // Decoded rows stay decoded across an append, and no further.
        fs::write(&tail_log, &prefix).unwrap();
        records.fingerprint(&tail_log).unwrap();
        assert_eq!(records.validated(&tail_log, prefix.len()), 0);
        records.record_validated(&tail_log, prefix.as_bytes());
        assert_eq!(records.validated(&tail_log, prefix.len()), prefix.len());
        assert_eq!(records.validated(&tail_log, prefix.len() - 1), 0);
        let longer = format!("{prefix}{appended}");
        fs::write(&tail_log, &longer).unwrap();
        assert_eq!(
            records.validated(&tail_log, longer.len()),
            0,
            "nothing is validated before the longer log has a record"
        );
        records.fingerprint(&tail_log).unwrap();
        assert_eq!(records.validated(&tail_log, longer.len()), prefix.len());
        fs::write(&tail_log, &prefix[..prefix.len() / 2]).unwrap();
        records.fingerprint(&tail_log).unwrap();
        assert_eq!(
            records.validated(&tail_log, prefix.len() / 2),
            0,
            "a log hashed in full again has no decoded rows"
        );

        let unsettled = Records {
            settle: Duration::from_secs(3600),
            ..records
        };
        let fresh = temp.path().join("fresh.jsonl");
        fs::write(&fresh, first).unwrap();
        unsettled.fingerprint(&fresh).unwrap();
        swap_keeping_stamp(&fresh, "{\"a\":2}\n");
        assert_eq!(
            unsettled.fingerprint(&fresh).unwrap(),
            Some(content_fingerprint("{\"a\":2}\n")),
            "a log modified a moment ago is not recorded"
        );
    }
}
