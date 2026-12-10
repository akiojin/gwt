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
//!
//! Resuming trusts the bytes before the record's position. A record is
//! therefore bound to the file it described (its identity where the platform
//! has one, and the bytes just before the position), and a caller that reads
//! the whole log to verify it replaces a record that disagrees.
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
const TAG: &[u8] = b"gwt-close-log-fingerprint-v4";
const BLOCK: usize = 64;
/// Bytes before the resume position whose hash a record keeps.
const ANCHOR_BYTES: u64 = 64 * 1024;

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
    /// Device and inode: a restored or replaced log is another file. Zero
    /// where the platform reports neither.
    identity: (u64, u64),
}

impl Stamp {
    fn of(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        #[cfg(unix)]
        let identity = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino())
        };
        #[cfg(not(unix))]
        let identity = (0, 0);
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok()?,
            identity,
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
    /// SHA-256 of the bytes from [`Record::anchor_start`] to `resume.at`.
    anchor: [u8; 32],
}

impl Record {
    fn anchor_start(resume: Resume, anchor_bytes: u64) -> u64 {
        resume.at.saturating_sub(anchor_bytes)
    }

    /// The SHA-256 this record yields for a longer log, given `window`, that
    /// log's bytes from the record's anchor on; `None` when the bytes before
    /// the resume position are not the ones the record described.
    fn resume(&self, window: &[u8], anchor_bytes: u64) -> Option<([u8; 32], Resume)> {
        let anchored = (self.resume.at - Self::anchor_start(self.resume, anchor_bytes)) as usize;
        let anchor: [u8; 32] = Sha256::digest(window.get(..anchored)?).into();
        (anchor == self.anchor).then(|| self.resume.hash(&window[anchored..]))
    }

    fn encode(&self, log: &Path) -> Option<Vec<u8>> {
        let modified = self.stamp.modified.duration_since(UNIX_EPOCH).ok()?;
        let mut body = Vec::with_capacity(180);
        body.extend(self.stamp.len.to_le_bytes());
        body.extend(modified.as_secs().to_le_bytes());
        body.extend(modified.subsec_nanos().to_le_bytes());
        body.extend(self.hash);
        body.extend(self.resume.at.to_le_bytes());
        for word in self.resume.state {
            body.extend(word.to_le_bytes());
        }
        body.extend(self.validated.to_le_bytes());
        body.extend(self.stamp.identity.0.to_le_bytes());
        body.extend(self.stamp.identity.1.to_le_bytes());
        body.extend(self.anchor);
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
                identity: (u64_at(100)?, u64_at(108)?),
            },
            hash: stored.get(20..52)?.try_into().ok()?,
            resume: Resume {
                at: u64_at(52)?,
                state,
            },
            validated: u64_at(92)?,
            anchor: stored.get(116..148)?.try_into().ok()?,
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
    anchor_bytes: u64,
}

impl Records {
    fn shared() -> Self {
        Self {
            dir: crate::paths::gwt_cache_dir().join("close-recovery"),
            min_bytes: MIN_BYTES,
            settle: SETTLE,
            anchor_bytes: ANCHOR_BYTES,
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
        let usable = |record: &Record| {
            record.stamp == stamp
                || (record.stamp.len < stamp.len && record.stamp.identity == stamp.identity)
        };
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

    fn forget(&self, log: &Path) {
        if let Some(memo) = MEMO
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_mut()
        {
            memo.remove(log);
        }
        let _ = fs::remove_file(self.file(log));
    }

    /// Hash the log whose bytes from `start` on are `window`, resuming from
    /// `from` when `window` begins at that record's anchor, and record the
    /// result when `stamp` describes exactly those bytes. `None` when `from`
    /// does not describe the bytes before its position.
    fn hash(
        &self,
        log: &Path,
        stamp: Option<Stamp>,
        from: Option<Record>,
        (start, window): (u64, &[u8]),
    ) -> Option<[u8; 32]> {
        let (hash, resume) = match from {
            Some(record) => record.resume(window, self.anchor_bytes)?,
            None => Resume::START.hash(window),
        };
        if let Some(stamp) = stamp {
            let anchor = Record::anchor_start(resume, self.anchor_bytes);
            let anchor = &window[(anchor - start) as usize..(resume.at - start) as usize];
            self.record(
                log,
                Record {
                    stamp,
                    hash,
                    resume,
                    // Appending leaves the rows decoded so far as they were.
                    validated: from.map_or(0, |record| record.validated),
                    anchor: Sha256::digest(anchor).into(),
                },
            );
        }
        Some(hash)
    }

    /// Hash `bytes`, the whole log, resuming from a record where one applies.
    fn hash_whole(&self, log: &Path, stamp: Option<Stamp>, bytes: &[u8]) -> [u8; 32] {
        let resumed = stamp
            .and_then(|stamp| self.lookup(log, stamp))
            .and_then(|record| {
                if Some(record.stamp) == stamp {
                    return Some(record.hash);
                }
                let start = Record::anchor_start(record.resume, self.anchor_bytes);
                let resumed =
                    self.hash(log, stamp, Some(record), (start, &bytes[start as usize..]));
                if resumed.is_none() {
                    self.forget(log);
                }
                resumed
            });
        resumed.unwrap_or_else(|| {
            self.hash(log, stamp, None, (0, bytes))
                .expect("hashing from the start resumes from no record")
        })
    }

    /// Read the whole log and hash all of it. A record that would have
    /// answered differently is replaced, so a later resume starts from what
    /// the log really holds.
    fn verify(&self, log: &Path) -> io::Result<Option<String>> {
        let before = Stamp::of(log);
        let bytes = match fs::read(log) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        std::str::from_utf8(&bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        if bytes.is_empty() {
            return Ok(None);
        }
        let stamp = before.filter(|stamp| {
            stamp.len == bytes.len() as u64 && Stamp::of(log).as_ref() == Some(stamp)
        });
        let (hash, resume) = Resume::START.hash(&bytes);
        // What the record on hand yields for this log, when it applies.
        let known = stamp
            .and_then(|stamp| self.lookup(log, stamp))
            .and_then(|record| {
                if Some(record.stamp) == stamp {
                    return Some((record.hash, record.validated));
                }
                let start = Record::anchor_start(record.resume, self.anchor_bytes) as usize;
                let (hash, _) = record.resume(&bytes[start..], self.anchor_bytes)?;
                Some((hash, record.validated))
            });
        let validated = known
            .filter(|(known, _)| *known == hash)
            .map(|(_, validated)| validated);
        if validated.is_none() {
            self.forget(log);
        }
        if let Some(stamp) = stamp {
            let anchor = Record::anchor_start(resume, self.anchor_bytes) as usize;
            self.record(
                log,
                Record {
                    stamp,
                    hash,
                    resume,
                    validated: validated.unwrap_or(0),
                    anchor: Sha256::digest(&bytes[anchor..resume.at as usize]).into(),
                },
            );
        }
        Ok(Some(hex(hash)))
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
        let hash = self.hash_whole(log, stamp, &bytes);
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
                let start = Record::anchor_start(record.resume, self.anchor_bytes);
                let mut window = Vec::new();
                let mut file = fs::File::open(log)?;
                file.seek(SeekFrom::Start(start))?;
                file.read_to_end(&mut window)?;
                let stamp = Some(stamp).filter(|stamp| {
                    stamp.len == start + window.len() as u64
                        && Stamp::of(log).as_ref() == Some(stamp)
                });
                if stamp.is_none() {
                    // The log changed while its tail was read.
                    return self.read_text(log);
                }
                match self.hash(log, stamp, Some(record), (start, &window)) {
                    Some(hash) => Ok(Some(hex(hash))),
                    // The record no longer describes what precedes it.
                    None => {
                        self.forget(log);
                        self.read_text(log)
                    }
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

/// [`close_log_fingerprint`] for callers that must verify the log itself:
/// reads and hashes all of it, and replaces a record that disagrees.
pub fn verified_close_log_fingerprint(log: &Path) -> io::Result<Option<String>> {
    Records::shared().verify(log)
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

    /// Three 76-byte rows: the resume position is byte 192 and, with a
    /// 64-byte anchor, the anchored bytes are 128..192.
    fn rows() -> String {
        format!("{{\"row\":\"{}\"}}\n", "0123456789abcdef".repeat(4)).repeat(3)
    }

    fn records(temp: &Path) -> Records {
        Records {
            dir: temp.join("cache"),
            min_bytes: 0,
            settle: Duration::ZERO,
            anchor_bytes: 64,
        }
    }

    #[test]
    fn a_record_resumes_only_the_log_it_described() {
        let temp = tempfile::tempdir().unwrap();
        let records = records(temp.path());
        let prefix = rows();
        let appended = "{\"b\":3}\n";

        // Bytes just before the resume position changed under the record.
        let log = temp.path().join("edited.jsonl");
        fs::write(&log, &prefix).unwrap();
        records.fingerprint(&log).unwrap();
        let mut edited = prefix.clone();
        edited.replace_range(150..154, "XXXX");
        let edited = format!("{edited}{appended}");
        fs::write(&log, &edited).unwrap();
        assert_eq!(
            records.fingerprint(&log).unwrap(),
            Some(content_fingerprint(&edited)),
            "changed bytes before the position hash the whole log"
        );
        fs::write(&log, &prefix).unwrap();
        records.read(&log).unwrap();
        fs::write(&log, &edited).unwrap();
        assert_eq!(
            records.read(&log).unwrap().1,
            Sha256::digest(&edited).as_slice()
        );

        // Another file took the log's place.
        #[cfg(unix)]
        {
            let log = temp.path().join("replaced.jsonl");
            fs::write(&log, &prefix).unwrap();
            records.fingerprint(&log).unwrap();
            let replacement = format!("{}{appended}", prefix.replacen("0123", "XXXX", 1));
            let staged = temp.path().join("staged.jsonl");
            fs::write(&staged, &replacement).unwrap();
            fs::rename(&staged, &log).unwrap();
            assert_eq!(
                records.fingerprint(&log).unwrap(),
                Some(content_fingerprint(&replacement)),
                "a replaced file hashes the whole log"
            );
        }
    }

    #[test]
    fn verifying_the_whole_log_replaces_a_record_that_disagrees() {
        let temp = tempfile::tempdir().unwrap();
        let records = records(temp.path());
        let prefix = rows();
        let appended = "{\"b\":3}\n";
        let log = temp.path().join("work-events-closed.jsonl");
        assert_eq!(records.verify(&log).unwrap(), None);
        fs::write(&log, "").unwrap();
        assert_eq!(records.verify(&log).unwrap(), None);

        // A verified log that agrees with its record keeps what was decoded.
        fs::write(&log, &prefix).unwrap();
        records.fingerprint(&log).unwrap();
        records.record_validated(&log, prefix.as_bytes());
        assert_eq!(
            records.verify(&log).unwrap(),
            Some(content_fingerprint(&prefix))
        );
        assert_eq!(records.validated(&log, prefix.len()), prefix.len());

        // Far from the position and in place, an edit followed by an append
        // is hashed as the old content plus the tail...
        let edited = format!("{}{appended}", prefix.replacen("0123", "XXXX", 1));
        fs::write(&log, &edited).unwrap();
        let stale = content_fingerprint(&format!("{prefix}{appended}"));
        assert_eq!(
            records.fingerprint(&log).unwrap().as_deref(),
            Some(stale.as_str())
        );
        // ...until a caller verifies the log itself.
        assert_eq!(
            records.verify(&log).unwrap(),
            Some(content_fingerprint(&edited))
        );
        assert_eq!(
            records.fingerprint(&log).unwrap(),
            Some(content_fingerprint(&edited)),
            "the record now describes what the log holds"
        );
        assert_eq!(
            records.validated(&log, edited.len()),
            0,
            "rows of a log that changed underneath are decoded again"
        );
        let longer = format!("{edited}{appended}");
        fs::write(&log, &longer).unwrap();
        assert_eq!(
            records.fingerprint(&log).unwrap(),
            Some(content_fingerprint(&longer))
        );

        fs::write(&log, [0xff, b'\n']).unwrap();
        assert_eq!(
            records.verify(&log).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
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
            anchor_bytes: 64,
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
