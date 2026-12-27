//! Which Session records the start of a project owner need not read again
//! (Issue #8631, cache-freshness-contract FR-158).
//!
//! The owner of every open project looks for Sessions that ended with their
//! host. A host keeps the records of tens of thousands of Sessions that ended
//! long ago, so each owner parsed all of them at each start only to find
//! nothing to do. What a record says cannot change while its file stays the
//! same, so the owners share a list of the files that had nothing to do.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::session_ledger::FileStamp;
use crate::{AgentStatus, Session};

/// Read every record again after this long.
const VALID_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Fewer new entries than this are cheaper to read again than to write down.
const WORTH_SAVING: usize = 32;

/// Seconds and nanoseconds of the modification, size, and inode.
type Mark = (u64, u32, u64, Option<u64>);

#[derive(Serialize, Deserialize)]
struct Saved {
    /// Another gwt may judge the same record in another way.
    gwt_version: String,
    schema_version: u32,
    /// Seconds since the epoch when the first entry was written down.
    since: u64,
    files: HashMap<String, Mark>,
}

/// Records that had nothing to do, by Session id.
pub struct SettledSessions {
    path: PathBuf,
    now: SystemTime,
    known: Saved,
    kept: HashMap<String, Mark>,
    learned: usize,
    looked_at: Option<Mark>,
}

impl SettledSessions {
    /// A list that is missing, old, damaged or of another version is empty.
    pub fn read(sessions_dir: &Path) -> Self {
        Self::read_at(sessions_dir, SystemTime::now())
    }

    fn read_at(sessions_dir: &Path, now: SystemTime) -> Self {
        let path = sessions_dir
            .with_file_name("cache")
            .join("settled-sessions.json");
        let known = Self::read_list(&path, now).unwrap_or_else(|| Saved {
            gwt_version: env!("CARGO_PKG_VERSION").to_owned(),
            schema_version: Session::CURRENT_SCHEMA_VERSION,
            since: seconds(now),
            files: HashMap::new(),
        });
        Self {
            path,
            now,
            known,
            kept: HashMap::new(),
            learned: 0,
            looked_at: None,
        }
    }

    fn read_list(path: &Path, now: SystemTime) -> Option<Saved> {
        let saved: Saved = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        let age = seconds(now).checked_sub(saved.since)?;
        (saved.gwt_version == env!("CARGO_PKG_VERSION")
            && saved.schema_version == Session::CURRENT_SCHEMA_VERSION
            && age < VALID_FOR.as_secs())
        .then_some(saved)
    }

    /// Whether this is still the file that had nothing to do. Call it before
    /// the record is read, so that a change during the read is seen next time.
    pub fn contains(&mut self, id: &str, path: &Path) -> bool {
        // A record that was just written can be replaced within one tick of
        // the clock of the filesystem, so it is never written down.
        self.looked_at = FileStamp::of(path)
            .filter(|stamp| stamp.is_settled(self.now))
            .and_then(|stamp| mark(&stamp));
        let known = self.looked_at.is_some() && self.known.files.get(id) == self.looked_at.as_ref();
        if known {
            self.keep(id);
        }
        known
    }

    /// Tell what the record that [`Self::contains`] just refused says. `true`
    /// when there is nothing to do for it, now or as long as the file stays.
    pub fn learn(&mut self, id: &str, session: &Session) -> bool {
        let settled = session.schema_version >= Session::CURRENT_SCHEMA_VERSION
            && (session.status == AgentStatus::Interrupted
                || !session.should_mark_interrupted_from_lifecycle());
        if settled && self.looked_at.is_some() {
            self.learned += 1;
            self.keep(id);
        }
        settled
    }

    fn keep(&mut self, id: &str) {
        if let Some(mark) = self.looked_at.take() {
            self.kept.insert(id.to_owned(), mark);
        }
    }

    /// Write the list down for the other owners and the next start. Each owner
    /// looks at every record, so the first one to finish writes for all.
    pub fn save(self) -> std::io::Result<()> {
        if self.learned < WORTH_SAVING {
            return Ok(());
        }
        let Some(parent) = self.path.parent() else {
            return Ok(());
        };
        std::fs::create_dir_all(parent)?;
        let lock = std::fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.path.with_extension("lock"))?;
        fs2::FileExt::lock_exclusive(&lock)?;
        let written = Self::read_list(&self.path, self.now);
        let covers = |saved: &Saved| {
            let known = |(id, mark)| saved.files.get(id) == Some(mark);
            self.kept.iter().all(known)
        };
        if written.as_ref().is_some_and(covers) {
            return Ok(());
        }
        let saved = Saved {
            files: self.kept,
            ..self.known
        };
        gwt_core::atomic_file::write_atomic(&self.path, &serde_json::to_vec(&saved)?)
    }
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn mark(stamp: &FileStamp) -> Option<Mark> {
    let modified = stamp.mtime.duration_since(UNIX_EPOCH).ok()?;
    Some((
        modified.as_secs(),
        modified.subsec_nanos(),
        stamp.size,
        stamp.inode,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AgentId;

    const HOUR: Duration = Duration::from_secs(60 * 60);

    fn saved_session(dir: &Path, id: &str) -> (PathBuf, Session) {
        let mut session = Session::new(dir, "work", AgentId::ClaudeCode);
        session.id = id.to_owned();
        session.update_status(AgentStatus::Stopped);
        session.save(dir).unwrap();
        (dir.join(format!("{id}.toml")), session)
    }

    /// AC-013 of SPEC core/cache-freshness-contract.
    #[test]
    fn a_record_with_nothing_to_do_is_known_until_its_file_changes_or_a_week_passed() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("sessions");
        std::fs::create_dir_all(&dir).unwrap();
        let ids = (0..WORTH_SAVING)
            .map(|n| format!("s{n}"))
            .collect::<Vec<_>>();
        let files = ids
            .iter()
            .map(|id| saved_session(&dir, id))
            .collect::<Vec<_>>();
        let start = |now: SystemTime| {
            let mut settled = SettledSessions::read_at(&dir, now);
            let mut read = Vec::new();
            for (id, (path, session)) in ids.iter().zip(&files) {
                if !settled.contains(id, path) {
                    read.push(id.clone());
                    assert!(settled.learn(id, session));
                }
            }
            settled.save().unwrap();
            read
        };
        let now = SystemTime::now();
        // Just written: another write may follow within the same clock tick.
        assert_eq!(start(now), ids);
        assert_eq!(start(now + HOUR), ids);
        assert!(start(now + HOUR).is_empty());
        // Every writer renames a new file into place.
        saved_session(&dir, "s3");
        assert_eq!(start(now + 2 * HOUR), ["s3"]);
        assert_eq!(start(now + HOUR + VALID_FOR), ids);
    }

    #[test]
    fn a_session_that_may_have_ended_with_its_host_is_never_written_down() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("sessions");
        std::fs::create_dir_all(&dir).unwrap();
        let (path, mut session) = saved_session(&dir, "working");
        session.update_status(AgentStatus::Running);
        session.record_hook_event("PreToolUse");
        let mut settled = SettledSessions::read_at(&dir, SystemTime::now() + HOUR);
        assert!(!settled.contains("working", &path));
        assert!(!settled.learn("working", &session));
        session.record_hook_event("Stop");
        session.record_completed_stop();
        session.schema_version = 0;
        assert!(!settled.learn("working", &session));
        assert!(settled.kept.is_empty());
    }
}
