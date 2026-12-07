//! Disposable record of the machine-local close log's last known fingerprint
//! (Issue #8121).
//!
//! Every reader used to hash the whole log, hundreds of megabytes on a busy
//! host, only to learn that nothing changed. The log is append-only, so an
//! append always changes its length: a reader that already hashed it records
//! the length, the modification time and the hash, and an unchanged length
//! and modification time reuse that hash. The fingerprint itself stays the
//! SHA-256 of the whole content, so values recorded earlier remain valid, and
//! a missing or unusable record only costs the full hash it replaces.
use super::persistence::write_atomic;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Smaller logs hash faster than the record can be consulted.
const MIN_BYTES: u64 = 1024 * 1024;
/// A log modified this recently may change again within one timestamp tick.
const SETTLE: Duration = Duration::from_secs(2);
const TAG: &[u8] = b"gwt-close-log-fingerprint-v1";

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

type Memo = HashMap<PathBuf, (Stamp, [u8; 32])>;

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

    fn encode(log: &Path, stamp: Stamp, hash: [u8; 32]) -> Option<Vec<u8>> {
        let modified = stamp.modified.duration_since(UNIX_EPOCH).ok()?;
        let mut body = Vec::with_capacity(84);
        body.extend(stamp.len.to_le_bytes());
        body.extend(modified.as_secs().to_le_bytes());
        body.extend(modified.subsec_nanos().to_le_bytes());
        body.extend(hash);
        let checksum = Sha256::new()
            .chain_update(TAG)
            .chain_update(log.as_os_str().as_encoded_bytes())
            .chain_update(&body)
            .finalize();
        body.extend(checksum);
        Some(body)
    }

    fn lookup(&self, log: &Path, stamp: Stamp) -> Option<[u8; 32]> {
        if stamp.len < self.min_bytes {
            return None;
        }
        let memo = MEMO
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|memo| memo.get(log).copied());
        if let Some((_, hash)) = memo.filter(|(recorded, _)| *recorded == stamp) {
            return Some(hash);
        }
        let stored = fs::read(self.file(log)).ok()?;
        let hash: [u8; 32] = stored.get(20..52)?.try_into().ok()?;
        (Self::encode(log, stamp, hash)? == stored).then_some(hash)
    }

    fn record(&self, log: &Path, stamp: Stamp, hash: [u8; 32]) {
        let settled = SystemTime::now()
            .duration_since(stamp.modified)
            .is_ok_and(|age| age >= self.settle);
        if stamp.len < self.min_bytes || !settled {
            return;
        }
        MEMO.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert_with(HashMap::new)
            .insert(log.to_path_buf(), (stamp, hash));
        if let Some(encoded) = Self::encode(log, stamp, hash) {
            let _ = write_atomic(&self.file(log), &encoded);
        }
    }

    fn read(&self, log: &Path) -> io::Result<(Vec<u8>, [u8; 32])> {
        let before = Stamp::of(log);
        let bytes = fs::read(log)?;
        // Only a read bracketed by one unchanged stamp describes these bytes.
        let stamp = before.filter(|stamp| {
            stamp.len == bytes.len() as u64 && Stamp::of(log).as_ref() == Some(stamp)
        });
        if let Some(hash) = stamp.and_then(|stamp| self.lookup(log, stamp)) {
            return Ok((bytes, hash));
        }
        let hash: [u8; 32] = Sha256::digest(&bytes).into();
        if let Some(stamp) = stamp {
            self.record(log, stamp, hash);
        }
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
            Some(hash) => Ok(Some(hex(hash))),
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
/// empty. The log is read only when no record matches its current length and
/// modification time.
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
    Records::shared().lookup(log, stamp).map(hex)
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
            "an append changes the length and is hashed in full"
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
