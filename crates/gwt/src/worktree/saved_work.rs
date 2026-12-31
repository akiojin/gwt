//! Clearing the changes that were set aside before a cleanup (Issue #8069).
//!
//! A person clears them from the list of what can be cleared, once that is
//! allowed, and can then choose how long they are kept (`[worktree_cleanup]`
//! `clear_from_list` and `saved_work_days`). Both are off by default. Either
//! way a copy goes only when nothing in it is only there
//! (`gwt_git::saved_work::why_copy_stays`), however old it is.

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use gwt_config::WorktreeCleanupConfig;
use gwt_core::timestamp::UtcTimestamp;
use gwt_git::saved_work::SavedWork;
use serde::{Deserialize, Serialize};

use crate::cli::worktree_gc;

/// Append-only history under the project data directory. While Git still has
/// the commit, a row is enough to bring a copy back.
pub const RECORD_FILE_NAME: &str = "saved-work-cleared.jsonl";
const LOCK_FILE_NAME: &str = "saved-work-cleared.lock";
/// How often the copies past their time are looked at.
const LOOK_AGAIN_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
/// The most copies one look reads.
const LOOKED_AT: usize = 1000;
/// What a person can choose, in days. 0 keeps the copies.
const DAYS: [u32; 4] = [0, 90, 180, 365];

/// What a person decided about clearing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clearing {
    /// Whether the list may clear anything at all.
    pub allowed: bool,
    pub saved_work_days: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyThatStays {
    pub commit: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cleared {
    pub commits: Vec<String>,
    pub kept: Vec<CopyThatStays>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum By {
    Person,
    Time,
}

#[derive(Debug, Serialize, Deserialize)]
struct Record {
    at: String,
    by: By,
    branch: String,
    commit: String,
    saved_at: String,
    file_count: usize,
}

pub fn clearing() -> Result<Clearing, String> {
    let config = super::read_settings()?.worktree_cleanup;
    Ok(Clearing {
        allowed: config.clear_from_list,
        saved_work_days: config.saved_work_days,
    })
}

/// Fails while the list may only show things, also when the settings cannot
/// tell.
pub fn allowed() -> Result<(), String> {
    match clearing() {
        Ok(Clearing { allowed: true, .. }) => Ok(()),
        Ok(_) => Err("Clearing from this list is switched off. Nothing was changed.".to_string()),
        Err(error) => Err(format!(
            "The gwt settings could not be read, so nothing was changed: {error}"
        )),
    }
}

/// Change what is given, and leave the rest of the settings as they are.
pub fn set_clearing(allowed: Option<bool>, days: Option<u32>) -> Result<Clearing, String> {
    if days.is_some_and(|days| !DAYS.contains(&days)) {
        return Err("Choose one of the listed times.".to_string());
    }
    gwt_config::Settings::update_at_path(&gwt_core::paths::gwt_config_path(), |settings| {
        let config = &mut settings.worktree_cleanup;
        config.clear_from_list = allowed.unwrap_or(config.clear_from_list);
        config.saved_work_days = days.unwrap_or(config.saved_work_days);
        Ok(())
    })
    .map_err(|error| format!("The setting could not be saved: {error}"))?;
    clearing()
}

/// Clear the copies a person picked. Each is judged again.
pub fn clear_picked(project_root: &Path, commits: &[String]) -> Result<Cleared, String> {
    allowed()?;
    let git_root = git_root(project_root);
    let (copies, _) = gwt_git::saved_work::list_saved_work(&git_root, None, LOOKED_AT)
        .map_err(|error| error.to_string())?;
    let picked = copies
        .into_iter()
        .filter(|copy| commits.contains(&copy.commit))
        .collect::<Vec<_>>();
    let mut done = clear(project_root, &git_root, picked, By::Person);
    for commit in commits {
        if !done.commits.contains(commit) && !done.kept.iter().any(|kept| kept.commit == *commit) {
            done.kept.push(CopyThatStays {
                commit: commit.clone(),
                reason: "It is no longer there".to_string(),
            });
        }
    }
    Ok(done)
}

fn git_root(project_root: &Path) -> PathBuf {
    worktree_gc::git_root_for(
        &dunce::canonicalize(project_root).unwrap_or_else(|_| project_root.to_path_buf()),
    )
}

fn clear(project_root: &Path, git_root: &Path, copies: Vec<SavedWork>, by: By) -> Cleared {
    let base = gwt_git::known_integration_base_branch(git_root);
    let mut done = Cleared::default();
    for copy in copies {
        // Two branches can share one copy; it is cleared once.
        if done.commits.contains(&copy.commit) {
            continue;
        }
        let kept = match &base {
            None => Some("No base branch on origin to compare with".to_string()),
            Some(base) => gwt_git::saved_work::clear_copy(
                git_root,
                &copy.commit,
                &format!("refs/remotes/origin/{base}"),
            )
            .unwrap_or_else(|error| Some(error.to_string())),
        };
        match kept {
            Some(reason) => done.kept.push(CopyThatStays {
                commit: copy.commit,
                reason,
            }),
            None => {
                record(project_root, &copy, by);
                done.commits.push(copy.commit);
            }
        }
    }
    done
}

fn record(project_root: &Path, copy: &SavedWork, by: By) {
    let row = Record {
        at: UtcTimestamp::now().to_rfc3339_seconds(),
        by,
        branch: copy.branch.clone(),
        commit: copy.commit.clone(),
        saved_at: copy.saved_at.clone(),
        file_count: copy.file_count,
    };
    let written = serde_json::to_string(&row)
        .map_err(std::io::Error::other)
        .and_then(|line| {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(project_file(project_root, RECORD_FILE_NAME)?)?;
            writeln!(file, "{line}")
        });
    if let Err(error) = written {
        tracing::warn!(%error, commit = copy.commit, "a cleared copy could not be recorded");
    }
}

fn project_file(project_root: &Path, name: &str) -> std::io::Result<PathBuf> {
    let dir = gwt_core::paths::gwt_project_dir_for_repo_path(project_root);
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join(name))
}

/// Called by the Issues scan on every pass. Costs nothing while clearing is off
/// or the copies are kept for good, and one comparison between two looks.
pub(super) fn maybe_spawn(project_root: &Path, config: &WorktreeCleanupConfig) {
    static RUNNING: AtomicBool = AtomicBool::new(false);
    static LOOKED: Mutex<Option<HashMap<PathBuf, Instant>>> = Mutex::new(None);
    let days = config.saved_work_days;
    if !config.clear_from_list || days == 0 {
        return;
    }
    let mut looked = LOOKED.lock().unwrap_or_else(PoisonError::into_inner);
    let looked = looked.get_or_insert_with(HashMap::new);
    if looked
        .get(project_root)
        .is_some_and(|at| at.elapsed() < LOOK_AGAIN_AFTER)
        || RUNNING.swap(true, Ordering::AcqRel)
    {
        return;
    }
    looked.insert(project_root.to_path_buf(), Instant::now());
    let root = project_root.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("saved-work-retention".to_string())
        .spawn(move || {
            if let Err(error) = clear_expired(&root, days, UtcTimestamp::now()) {
                tracing::warn!(%error, "saved work: the copies past their time were not looked at");
            }
            RUNNING.store(false, Ordering::Release);
        });
    if let Err(error) = spawned {
        RUNNING.store(false, Ordering::Release);
        tracing::warn!(%error, "saved work: failed to start the thread");
    }
}

/// Clear what was set aside more than `days` ago. A copy whose name does not
/// tell when it was set aside stays.
fn clear_expired(project_root: &Path, days: u32, now: UtcTimestamp) -> Result<Cleared, String> {
    use fs2::FileExt as _;

    let lock = project_file(project_root, LOCK_FILE_NAME)
        .and_then(|path| {
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(path)
        })
        .map_err(|error| error.to_string())?;
    if lock.try_lock_exclusive().is_err() {
        // Another gwt process on this host is already at it.
        return Ok(Cleared::default());
    }
    let git_root = git_root(project_root);
    let (copies, _) = gwt_git::saved_work::list_saved_work(&git_root, None, usize::MAX)
        .map_err(|error| error.to_string())?;
    let oldest_kept = now - time::Duration::days(i64::from(days));
    let expired = copies
        .into_iter()
        .filter(|copy| {
            UtcTimestamp::parse_from_rfc3339(&copy.saved_at).is_ok_and(|at| at < oldest_kept)
        })
        .collect();
    let done = clear(project_root, &git_root, expired, By::Time);
    tracing::info!(
        cleared = done.commits.len(),
        kept = done.kept.len(),
        days,
        "saved work: looked at the copies past their time"
    );
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(cwd: &Path, args: &[&str]) -> String {
        let output = gwt_core::process::hidden_command("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .expect("git");
        assert!(output.status.success(), "git {args:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    struct Fixture {
        _home: gwt_core::test_support::ScopedGwtHome,
        tmp: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let tmp = tempfile::tempdir().expect("tempdir");
            let home = gwt_core::test_support::ScopedGwtHome::set(tmp.path().join("home"));
            let fixture = Self { _home: home, tmp };
            let repo = fixture.repo();
            std::fs::create_dir_all(&repo).expect("repo");
            git(&repo, &["init", "-q", "-b", "develop"]);
            for (key, value) in [("user.email", "t@example.com"), ("user.name", "t")] {
                git(&repo, &["config", key, value]);
            }
            fixture.commit("README.md", "first");
            fixture.land();
            fixture
        }

        fn repo(&self) -> PathBuf {
            self.tmp.path().join("repo")
        }

        fn commit(&self, file: &str, text: &str) -> String {
            let repo = self.repo();
            std::fs::write(repo.join(file), text).expect("write");
            git(&repo, &["add", "-A"]);
            git(&repo, &["commit", "-q", "-m", text]);
            git(&repo, &["rev-parse", "HEAD"])
        }

        fn land(&self) {
            git(
                &self.repo(),
                &["update-ref", "refs/remotes/origin/develop", "HEAD"],
            );
        }

        /// A copy of `file` that was set aside at `label`.
        fn copy(&self, label: &str, file: &str) -> String {
            let repo = self.repo();
            let at = git(&repo, &["rev-parse", "HEAD"]);
            let commit = self.commit(file, file);
            git(&repo, &["reset", "-q", "--hard", &at]);
            let name = format!("refs/gwt/rescue/work/issue-1/{label}");
            git(&repo, &["update-ref", &name, &commit]);
            commit
        }

        fn left(&self) -> Vec<String> {
            gwt_git::saved_work::list_saved_work(&self.repo(), None, 10)
                .expect("list")
                .0
                .into_iter()
                .map(|copy| copy.commit)
                .collect()
        }
    }

    /// AC-018: nothing is cleared until a person allows it, and the choice
    /// leaves the other settings alone.
    #[test]
    fn the_list_clears_nothing_until_it_is_allowed() {
        let fixture = Fixture::new();
        let copy = fixture.copy("20260101T000000Z-aaaaaaaaaaaa", "a.txt");
        fixture.commit("a.txt", "a.txt");
        fixture.land();
        let off = Clearing {
            allowed: false,
            saved_work_days: 0,
        };
        assert_eq!(clearing(), Ok(off));
        let picked = [copy.clone(), "0".repeat(40)];
        assert!(clear_picked(&fixture.repo(), &picked)
            .unwrap_err()
            .contains("switched off"));
        assert_eq!(fixture.left(), [copy.clone()]);

        let config = gwt_core::paths::gwt_config_path();
        std::fs::create_dir_all(config.parent().expect("folder")).expect("folder");
        std::fs::write(&config, "[worktree_cleanup]\nmode = \"propose\"\n").expect("write");
        assert!(set_clearing(None, Some(1)).is_err());
        assert_eq!(
            set_clearing(Some(true), None),
            Ok(Clearing {
                allowed: true,
                ..off
            })
        );
        let saved = gwt_config::Settings::load_from_path(&config).expect("settings");
        assert_eq!(
            saved.worktree_cleanup.mode,
            gwt_config::WorktreeCleanupMode::Propose
        );
        let done = clear_picked(&fixture.repo(), &picked).expect("cleared");
        assert_eq!(done.commits, [copy.clone()]);
        assert_eq!(done.kept.len(), 1, "a copy that is not there is reported");
        assert!(fixture.left().is_empty());
        let history = std::fs::read_to_string(
            project_file(&fixture.repo(), RECORD_FILE_NAME).expect("folder"),
        )
        .expect("history");
        assert!(history.contains(&copy) && history.contains("\"by\":\"person\""));

        std::fs::write(&config, "not a setting").expect("write");
        assert!(allowed().is_err(), "unreadable settings allow nothing");
    }

    /// AC-019: time alone clears nothing.
    #[test]
    fn a_copy_past_its_time_goes_only_when_all_of_it_is_merged() {
        let fixture = Fixture::new();
        let old = fixture.copy("20260101T000000Z-aaaaaaaaaaaa", "merged.txt");
        let only_here = fixture.copy("20260102T000000Z-bbbbbbbbbbbb", "mine.txt");
        let unnamed = fixture.copy("before-the-names", "merged-too.txt");
        let new = fixture.copy("20260601T000000Z-cccccccccccc", "merged-new.txt");
        for file in ["merged.txt", "merged-too.txt", "merged-new.txt"] {
            fixture.commit(file, file);
        }
        fixture.land();
        let now = UtcTimestamp::parse_from_rfc3339("2026-07-01T00:00:00Z").expect("time");
        let done = clear_expired(&fixture.repo(), 90, now).expect("looked");
        assert_eq!(done.commits, [old]);
        assert_eq!(done.kept.len(), 1);
        let mut left = fixture.left();
        left.sort();
        let mut expected = vec![only_here, unnamed, new];
        expected.sort();
        assert_eq!(left, expected);
    }
}
