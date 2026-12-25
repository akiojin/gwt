//! Whose turn it is when more projects have work to start than places are free
//! (work-slots FR-008): the project with less at work first, then the one that
//! waits longer. Each project writes only its own file, so none waits for
//! another's lock.

use std::{fs, io, path::Path, path::PathBuf};

use serde::{Deserialize, Serialize};

/// How often a project that waits says so again.
const RENEW_SECS: u64 = 60;
/// A project that stopped saying so no longer waits.
const FRESH_SECS: u64 = 150;
/// A project that lets a free place pass for this long cannot use it, and the
/// others stop leaving it.
const UNUSED_SECS: u64 = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Turn {
    /// Unix seconds.
    since: u64,
    seen: u64,
    working: usize,
    /// Since when a place is free for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    free_since: Option<u64>,
}

fn dir() -> PathBuf {
    gwt_core::paths::gwt_home().join("machine-state/agent-turns")
}

fn key(project_root: &Path) -> String {
    gwt_core::paths::project_scope_hash(project_root).to_string()
}

fn read(path: &Path) -> Option<Turn> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// What a project with work to start tells the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Waiting {
    pub working: usize,
    pub place_is_free: bool,
}

/// Say that this project waits, or with `None` that it does not.
pub fn report(project_root: &Path, waiting: Option<Waiting>) -> io::Result<()> {
    report_at(&key(project_root), waiting, now())
}

fn report_at(key: &str, waiting: Option<Waiting>, now: u64) -> io::Result<()> {
    let path = dir().join(format!("{key}.json"));
    let before = read(&path);
    let Some(waiting) = waiting else {
        return match fs::remove_file(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    };
    // Whoever just got a place waits anew for the next one.
    let kept = before.as_ref().filter(|before| {
        before.working >= waiting.working && now.saturating_sub(before.seen) <= FRESH_SECS
    });
    let turn = Turn {
        since: kept.map_or(now, |before| before.since),
        seen: now,
        working: waiting.working,
        free_since: waiting
            .place_is_free
            .then(|| kept.and_then(|before| before.free_since).unwrap_or(now)),
    };
    if kept.is_some_and(|before| {
        now.saturating_sub(before.seen) < RENEW_SECS
            && (before.working, before.free_since) == (turn.working, turn.free_since)
    }) {
        return Ok(());
    }
    gwt_config::home::assert_test_path(&path);
    fs::create_dir_all(dir())?;
    let bytes = serde_json::to_vec(&turn).map_err(io::Error::other)?;
    gwt_core::atomic_file::write_atomic(&path, &bytes)
}

/// How many other projects get a free place before this one.
pub fn ahead_of(project_root: &Path, working: usize) -> usize {
    ahead_of_at(&key(project_root), working, now())
}

fn ahead_of_at(key: &str, working: usize, now: u64) -> usize {
    let Ok(entries) = fs::read_dir(dir()) else {
        return 0;
    };
    let since = read(&dir().join(format!("{key}.json"))).map_or(now, |turn| turn.since);
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let other = path
                .extension()
                .is_some_and(|extension| extension == "json")
                .then(|| path.file_stem()?.to_str().map(str::to_string))
                .flatten()
                .filter(|other| other != key)?;
            Some((other, read(&path)?))
        })
        .filter(|(other, turn)| {
            now.saturating_sub(turn.seen) <= FRESH_SECS
                && turn
                    .free_since
                    .is_none_or(|free| now.saturating_sub(free) <= UNUSED_SECS)
                && (turn.working, turn.since, other.as_str()) < (working, since, key)
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waits(working: usize) -> Option<Waiting> {
        Some(Waiting {
            working,
            place_is_free: false,
        })
    }

    #[test]
    fn less_at_work_goes_first_then_the_longer_wait() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        assert_eq!(ahead_of_at("a", 0, 100), 0);
        report_at("a", waits(2), 100).unwrap();
        report_at("b", waits(0), 110).unwrap();
        assert_eq!((ahead_of_at("a", 2, 111), ahead_of_at("b", 0, 111)), (1, 0));
        // One of A's ends: B still has less at work.
        assert_eq!(ahead_of_at("a", 1, 111), 1);
        // The same number at work: A waits longer, until it gets a place.
        report_at("b", waits(2), 112).unwrap();
        assert_eq!((ahead_of_at("a", 2, 113), ahead_of_at("b", 2, 113)), (0, 1));
        report_at("a", waits(3), 114).unwrap();
        report_at("b", waits(3), 115).unwrap();
        assert_eq!((ahead_of_at("a", 3, 116), ahead_of_at("b", 3, 116)), (0, 1));
        report_at("b", None, 117).unwrap();
        report_at("b", None, 117).unwrap();
        assert_eq!(ahead_of_at("a", 9, 118), 0);
    }

    /// Nobody waits for a project that is gone or cannot start anything.
    #[test]
    fn a_place_is_not_left_empty_for_long() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        report_at("gone", waits(0), 100).unwrap();
        assert_eq!(ahead_of_at("a", 1, 100 + FRESH_SECS), 1);
        assert_eq!(ahead_of_at("a", 1, 101 + FRESH_SECS), 0);

        let free = Some(Waiting {
            working: 0,
            place_is_free: true,
        });
        for at in (1_000..=1_400).step_by(5) {
            report_at("stuck", free, at).unwrap();
            let expected = usize::from(at <= 1_000 + UNUSED_SECS);
            assert_eq!(ahead_of_at("a", 1, at), expected, "{at}");
        }
    }
}
