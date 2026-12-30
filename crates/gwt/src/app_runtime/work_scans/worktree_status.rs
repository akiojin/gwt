//! What `git status` said about each finished worktree, kept from one start of
//! gwt to the next. The answers are for display only: whoever removes a
//! worktree asks Git about it on the spot.

use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use gwt_core::timestamp::UtcTimestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    checkout, file_fingerprint, user_config_home, user_home, StatusChanges, WorkScanInputs,
};

/// The name before each clone had a file of its own.
const FORMER_FILE_NAME: &str = "worktree-status.json";
const SCHEMA_VERSION: u32 = 1;

/// Old answers that one scan asks for again without a sign of a change. After a
/// night they are all old at once, and one Git process each is a minute of work.
const RENEWALS_PER_SCAN: usize = 8;

/// A scan that asks Git about more worktrees than this says why in the log.
const MANY_QUESTIONS: usize = RENEWALS_PER_SCAN;

/// The last `git status` verdict of each worktree. One seat at work changes one
/// worktree, and a host keeps hundreds of finished ones (Issue #8121).
#[derive(Default)]
pub(in crate::app_runtime) struct WorktreeStatusCache {
    verdicts: HashMap<PathBuf, StatusVerdict>,
    /// Where they are kept. `None` before the first scan.
    file: Option<PathBuf>,
    /// Some differ from the file.
    unsaved: bool,
    renewals_left: usize,
    /// When an agent last did something in each worktree. Read once in a scan,
    /// and only for an answer that no watch vouches for.
    activity: Option<Option<HashMap<PathBuf, UtcTimestamp>>>,
    repositories: Repositories,
    /// `WorkScanInputs::settings_digest` in this scan.
    settings: Option<String>,
    /// Whether no watch covers one of the answers since `begin_scan`, or an old
    /// one waits for its turn. A later scan has to look at each again.
    unsettled: bool,
    /// How many worktrees the scan asked Git about, and how many it did not.
    asked: usize,
    reused: usize,
    /// `StatusChanges::reason` when the scan began.
    reason: Option<String>,
}

struct StatusVerdict {
    /// The watch it was measured or last confirmed under, and the newest change
    /// then; another watch numbers changes anew.
    watched: Option<(Arc<Mutex<StatusChanges>>, u64)>,
    /// Of a worktree at work, which changes all the time: the file leaves it
    /// out, so that the next start asks, and no change costs a write.
    in_use: bool,
    kept: KeptVerdict,
}

#[derive(Clone, Serialize, Deserialize)]
struct KeptVerdict {
    dirty: bool,
    measured_at: UtcTimestamp,
    /// The settings of Git it was measured under.
    settings: Option<String>,
    /// The version of gwt that judged it.
    judged_by: String,
    evidence: Evidence,
}

#[derive(Serialize, Deserialize)]
struct KeptFile {
    schema_version: u32,
    worktrees: BTreeMap<PathBuf, KeptVerdict>,
}

/// What a commit, a checkout, a staged file, or an entry that came to the top or
/// went from it leaves behind, without asking Git. An edit of a file that was
/// there leaves nothing here: the watch reports it, and an agent that makes one
/// is active.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Evidence {
    head: String,
    /// What the checked out branch points to.
    tip: Option<String>,
    index: Option<FileMark>,
    config: Option<FileMark>,
    folder: FileMark,
    /// The settings at their usual places. `KeptVerdict::settings` has all of
    /// them, but only while the watch runs and Git answers.
    usual_settings: String,
}

/// Like `FileVersion`, in a form that a file can hold.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FileMark {
    modified: Duration,
    len: u64,
    #[serde(default)]
    version: Option<(u64, u64, i64, i64)>,
}

impl FileMark {
    fn of(path: &Path) -> Option<Self> {
        let metadata = fs::metadata(path).ok()?;
        #[cfg(unix)]
        let version = {
            use std::os::unix::fs::MetadataExt;
            Some((
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ))
        };
        #[cfg(not(unix))]
        let version = None;
        Some(Self {
            modified: metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?,
            len: metadata.len(),
            version,
        })
    }

    /// `None` when it cannot be told whether the file is there.
    fn if_any(path: &Path) -> Option<Option<Self>> {
        match path.try_exists() {
            Ok(false) => Some(None),
            Ok(true) => Self::of(path).map(Some),
            Err(_) => None,
        }
    }
}

impl Evidence {
    /// The canonical worktree and what it shows now.
    fn of(worktree: &Path, repositories: &mut Repositories) -> Option<(PathBuf, Self)> {
        let (worktree, git_dir) = checkout(worktree)?;
        let common = match fs::read_to_string(git_dir.join("commondir")) {
            Ok(common) => git_dir.join(common.trim()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => git_dir.clone(),
            Err(_) => return None,
        };
        let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
        let tip = match head.trim().strip_prefix("ref:").map(str::trim) {
            Some(reference) => Some(repositories.tip(&common, reference)?),
            None => None,
        };
        let evidence = Self {
            tip,
            index: FileMark::if_any(&git_dir.join("index"))?,
            config: FileMark::if_any(&git_dir.join("config.worktree"))?,
            folder: FileMark::of(&worktree)?,
            usual_settings: repositories.usual_settings(&common),
            head,
        };
        Some((worktree, evidence))
    }
}

/// What the worktrees of a repository share, by its common Git directory and
/// read once in a scan.
#[derive(Default)]
struct Repositories {
    /// The branches of `packed-refs`: a busy repository has thousands, and most
    /// finished branches are only there.
    packed: HashMap<PathBuf, Option<HashMap<String, String>>>,
    usual_settings: HashMap<PathBuf, String>,
}

impl Repositories {
    fn usual_settings(&mut self, common: &Path) -> String {
        let read = || {
            let own = ["config", "info/exclude", "info/attributes"].map(|name| common.join(name));
            let home = user_home().map(|home| home.join(".gitconfig"));
            let config = user_config_home().map(|config| {
                ["config", "ignore", "attributes"].map(|name| config.join("git").join(name))
            });
            let mut digest = Sha256::new();
            for file in own
                .into_iter()
                .chain(home)
                .chain(config.into_iter().flatten())
            {
                let content = file_fingerprint(&file);
                digest.update([u8::from(content.is_some())]);
                digest.update(content.unwrap_or_default());
            }
            format!("{:x}", digest.finalize())
        };
        let known = self.usual_settings.entry(common.to_path_buf());
        known.or_insert_with(read).clone()
    }

    /// What `reference` points to. `None` when it cannot be told; a branch
    /// without a commit points to nothing.
    fn tip(&mut self, common: &Path, reference: &str) -> Option<String> {
        match fs::read_to_string(common.join(reference)) {
            Ok(tip) => return Some(tip.trim().to_owned()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
        let branches = self.packed.entry(common.to_path_buf()).or_insert_with(|| {
            let packed = match fs::read_to_string(common.join("packed-refs")) {
                Ok(packed) => packed,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(_) => return None,
            };
            let named = packed.lines().filter_map(|line| line.split_once(' '));
            Some(
                named
                    .filter(|(_, name)| name.starts_with("refs/heads/"))
                    .map(|(tip, name)| (name.to_owned(), tip.to_owned()))
                    .collect(),
            )
        });
        Some(
            branches
                .as_ref()?
                .get(reference)
                .cloned()
                .unwrap_or_default(),
        )
    }
}

/// How long a verdict counts without a notice. It is long, because a scan looks
/// at every change it is told of; each worktree has its own, so that they do not
/// all fall due in one scan.
pub(super) fn verdict_lifetime(worktree: &Path) -> Duration {
    const HOUR: u64 = 60 * 60;
    let digest = Sha256::digest(worktree.as_os_str().as_encoded_bytes());
    let spread = u64::from(u16::from_be_bytes([digest[0], digest[1]])) % (6 * HOUR);
    Duration::from_secs(6 * HOUR + spread)
}

impl KeptVerdict {
    fn is_old(&self, worktree: &Path) -> bool {
        // A clock that was set back makes it old as well.
        let age = SystemTime::now().duration_since(self.measured_at.into());
        !age.is_ok_and(|age| age < verdict_lifetime(worktree))
            || self.judged_by != env!("CARGO_PKG_VERSION")
    }
}

impl WorktreeStatusCache {
    /// `project` is where the answers are kept between two starts of gwt.
    pub(in crate::app_runtime) fn begin_scan(&mut self, inputs: &WorkScanInputs, project: &Path) {
        self.unsettled = false;
        (self.asked, self.reused) = (0, 0);
        self.reason = inputs.status_changes().reason.take();
        self.settings = inputs.settings_digest();
        self.renewals_left = RENEWALS_PER_SCAN;
        self.activity = None;
        self.repositories = Repositories::default();
        let file = kept_in(project);
        if self.file.as_ref() != Some(&file) {
            let missing = matches!(file.try_exists(), Ok(false));
            self.verdicts = load(&if missing {
                file.with_file_name(FORMER_FILE_NAME)
            } else {
                file.clone()
            });
            self.unsaved = false;
            self.file = Some(file);
        }
        // Forget worktrees that are no longer scanned.
        if let Some(roots) = &inputs.roots {
            let before = self.verdicts.len();
            self.verdicts
                .retain(|worktree, _| roots.worktrees.contains(worktree));
            self.unsaved |= self.verdicts.len() != before;
        }
    }

    /// Whether the watch covers every answer since `begin_scan`.
    pub(in crate::app_runtime) fn is_settled(&self) -> bool {
        !self.unsettled
    }

    /// Keep the answers for the next start, and say in the log why this scan
    /// cost many Git processes, if it did.
    pub(in crate::app_runtime) fn end_scan(&mut self) {
        if self.asked > MANY_QUESTIONS {
            let reason = match &self.reason {
                Some(reason) => reason,
                None => "no earlier answer stands",
            };
            let (asked, reused, watched) = (self.asked, self.reused, !self.unsettled);
            tracing::info!(
                asked,
                reused,
                watched,
                reason,
                "Git was asked about many worktrees"
            );
        }
        self.save();
    }

    /// A lost file costs only new questions.
    fn save(&mut self) {
        let Some(file) = self.file.as_ref().filter(|_| self.unsaved) else {
            return;
        };
        let worktrees = self.verdicts.iter().filter(|(_, verdict)| !verdict.in_use);
        let kept = KeptFile {
            schema_version: SCHEMA_VERSION,
            worktrees: worktrees
                .map(|(worktree, verdict)| (worktree.clone(), verdict.kept.clone()))
                .collect(),
        };
        let written = serde_json::to_vec(&kept)
            .map_err(std::io::Error::other)
            .and_then(|bytes| {
                fs::create_dir_all(file.parent().unwrap_or(Path::new("")))?;
                gwt_core::atomic_file::write_atomic(file, &bytes)
            });
        match written {
            Ok(()) => self.unsaved = false,
            Err(error) => {
                tracing::warn!(%error, "what Git said about finished worktrees is not kept");
            }
        }
    }

    /// `in_use` when a process runs in it now.
    pub(in crate::app_runtime) fn dirty(
        &mut self,
        inputs: &WorkScanInputs,
        worktree: &Path,
        in_use: bool,
        measure: impl FnOnce() -> gwt_core::Result<bool>,
    ) -> gwt_core::Result<bool> {
        // Before the measurement, so that a change during it counts as later.
        let position = inputs.status_position(worktree);
        let settings = self.settings.clone();
        let watched = position
            .as_ref()
            .and_then(|(worktree, _)| self.watched_answer(inputs, worktree));
        if let Some(dirty) = watched {
            self.reused += 1;
            return Ok(dirty);
        }
        let Some((worktree, evidence)) = Evidence::of(worktree, &mut self.repositories) else {
            self.unsettled = true;
            self.asked += 1;
            return measure();
        };
        let watched = position.map(|(_, position)| (Arc::clone(&inputs.changes), position));
        self.unsettled |= watched.is_none();
        let reusable = !in_use
            && self.verdicts.get(&worktree).is_some_and(|known| {
                // What ran there may have gone on after the question, and not
                // every process leaves a record of its work.
                !known.in_use
                    && known.kept.evidence == evidence
                    && (settings.is_none() || known.kept.settings == settings)
                    && !known.surely_moved(inputs, &worktree)
            })
            && self.nobody_worked_in(&worktree);
        if reusable {
            let old = self.verdicts[&worktree].kept.is_old(&worktree);
            if !old || self.renewals_left == 0 {
                self.unsettled |= old;
                self.reused += 1;
                let known = self.verdicts.get_mut(&worktree).expect("it was just there");
                known.watched = watched;
                return Ok(known.kept.dirty);
            }
            self.renewals_left -= 1;
        }
        let known = self.verdicts.remove(&worktree);
        self.unsaved |= known.is_some_and(|known| !known.in_use);
        self.asked += 1;
        let measured_at = UtcTimestamp::now();
        let dirty = measure()?;
        self.unsaved |= !in_use;
        let kept = KeptVerdict {
            dirty,
            measured_at,
            settings,
            judged_by: env!("CARGO_PKG_VERSION").to_owned(),
            evidence,
        };
        self.verdicts.insert(
            worktree,
            StatusVerdict {
                watched,
                in_use,
                kept,
            },
        );
        Ok(dirty)
    }

    /// The answer that the watch vouches for.
    fn watched_answer(&self, inputs: &WorkScanInputs, worktree: &Path) -> Option<bool> {
        let known = self.verdicts.get(worktree)?;
        let (changes, position) = known.watched.as_ref()?;
        let stands = Arc::ptr_eq(changes, &inputs.changes)
            && known.kept.settings == self.settings
            && !known.kept.is_old(worktree)
            && !inputs
                .status_changes()
                .moved_since(worktree, known.branch(), *position);
        stands.then_some(known.kept.dirty)
    }

    fn nobody_worked_in(&mut self, worktree: &Path) -> bool {
        let Some(activity) = self.activity.get_or_insert_with(last_activity) else {
            return false;
        };
        let measured_at = self.verdicts[worktree].kept.measured_at;
        activity
            .get(worktree)
            .is_none_or(|last| *last < measured_at)
    }
}

impl StatusVerdict {
    /// The branch it was measured on.
    fn branch(&self) -> Option<&str> {
        let reference = self.kept.evidence.head.trim().strip_prefix("ref:")?;
        reference.trim().strip_prefix("refs/heads/")
    }

    /// Whether the watch reported a change that surely concerns this worktree.
    fn surely_moved(&self, inputs: &WorkScanInputs, worktree: &Path) -> bool {
        self.watched.as_ref().is_some_and(|(changes, position)| {
            let itself = |changes: &StatusChanges| {
                changes.surely_moved_since(worktree, self.branch(), *position)
            };
            itself(
                &changes
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            ) || (Arc::ptr_eq(changes, &inputs.changes)
                && inputs.status_changes().lost.contains(worktree))
        })
    }
}

/// When an agent last did something in each worktree; `None` when the records
/// cannot be read.
fn last_activity() -> Option<HashMap<PathBuf, UtcTimestamp>> {
    let sessions = gwt_core::paths::gwt_sessions_dir();
    let sessions = match gwt_agent::session_ledger::load_sessions_shared(&sessions) {
        Ok(sessions) => sessions,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(_) => return None,
    };
    let mut activity: HashMap<PathBuf, UtcTimestamp> = HashMap::new();
    for session in sessions {
        let last = session.updated_at.max(session.last_activity_at);
        let known = activity
            .entry(session.worktree_path.clone())
            .or_insert(last);
        *known = last.max(*known);
    }
    // The records name a folder as it was given. Few of them still exist.
    let canonical: Vec<_> = activity
        .iter()
        .filter_map(|(path, last)| Some((dunce::canonicalize(path).ok()?, *last)))
        .collect();
    for (path, last) in canonical {
        let known = activity.entry(path).or_insert(last);
        *known = last.max(*known);
    }
    Some(activity)
}

/// Two clones of one repository share the folder of the project, and each knows
/// only its own worktrees. In one file they dropped the answers of each other.
fn kept_in(project: &Path) -> PathBuf {
    let folder = gwt_core::paths::gwt_project_dir_for_repo_path(project);
    let Some(clone) = gwt_core::repo_hash::repository_common_dir(project) else {
        return folder.join(FORMER_FILE_NAME);
    };
    let clone = Sha256::digest(clone.as_os_str().as_encoded_bytes());
    folder.join(format!("worktree-status-{:.16}.json", format!("{clone:x}")))
}

fn load(file: &Path) -> HashMap<PathBuf, StatusVerdict> {
    let kept = fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<KeptFile>(&bytes).ok())
        .filter(|kept| kept.schema_version == SCHEMA_VERSION);
    let worktrees = kept.map(|kept| kept.worktrees).unwrap_or_default();
    let verdict = |kept| StatusVerdict {
        watched: None,
        in_use: false,
        kept,
    };
    worktrees
        .into_iter()
        .map(|(worktree, kept)| (worktree, verdict(kept)))
        .collect()
}

#[cfg(test)]
mod tests {
    use gwt_core::test_support::ScopedGwtHome;

    use super::*;

    struct Fixture {
        repo: PathBuf,
        worktrees: Vec<PathBuf>,
    }

    /// A repository with `count` finished worktrees, each on its own branch.
    fn fixture(root: &Path, count: usize) -> Fixture {
        let root = dunce::canonicalize(root).unwrap();
        let repo = root.join("repo");
        let git = repo.join(".git");
        fs::create_dir_all(git.join("refs/heads")).unwrap();
        fs::write(git.join("config"), "[core]\n\tbare = false\n").unwrap();
        fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(git.join("refs/heads/main"), "first\n").unwrap();
        let worktrees = (0..count).map(|n| {
            let (worktree, git_dir) = (
                root.join(format!("w{n}")),
                git.join(format!("worktrees/w{n}")),
            );
            fs::create_dir_all(&worktree).unwrap();
            fs::create_dir_all(&git_dir).unwrap();
            fs::write(
                worktree.join(".git"),
                format!("gitdir: {}\n", git_dir.display()),
            )
            .unwrap();
            fs::write(git_dir.join("commondir"), "../..\n").unwrap();
            fs::write(git_dir.join("HEAD"), format!("ref: refs/heads/w{n}\n")).unwrap();
            fs::write(git_dir.join("index"), "index").unwrap();
            worktree
        });
        let worktrees = worktrees.collect();
        let packed: String = (0..count)
            .map(|n| format!("aa{n} refs/heads/w{n}\n"))
            .collect();
        fs::write(git.join("packed-refs"), packed).unwrap();
        Fixture { repo, worktrees }
    }

    impl Fixture {
        /// The numbers of the worktrees that one scan asked Git about.
        fn scan(&self, cache: &mut WorktreeStatusCache, inputs: &WorkScanInputs) -> Vec<usize> {
            let mut asked = Vec::new();
            cache.begin_scan(inputs, &self.repo);
            for (number, worktree) in self.worktrees.iter().enumerate() {
                let answer = cache.dirty(inputs, worktree, false, || {
                    asked.push(number);
                    Ok(number == 1)
                });
                assert_eq!(answer.unwrap(), number == 1);
            }
            cache.save();
            asked
        }
    }

    /// Issue #8631: every start of gwt, and every scan while nothing could be
    /// watched, asked Git about each finished worktree.
    #[test]
    fn a_new_start_asks_only_about_what_changed_since_the_last_one() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let fixture = fixture(temp.path(), 5);
        let nothing_watched = WorkScanInputs::default();
        let start = || fixture.scan(&mut WorktreeStatusCache::default(), &nothing_watched);
        assert_eq!(start(), [0, 1, 2, 3, 4]);
        assert!(start().is_empty());

        let git = fixture.repo.join(".git");
        fs::write(git.join("worktrees/w0/index"), "staged").unwrap();
        assert_eq!(start(), [0]);
        fs::write(git.join("refs/heads/w1"), "a commit\n").unwrap();
        assert_eq!(start(), [1]);
        fs::write(git.join("worktrees/w2/HEAD"), "ref: refs/heads/main\n").unwrap();
        assert_eq!(start(), [2]);
        fs::write(fixture.worktrees[3].join("new.txt"), "new").unwrap();
        assert_eq!(start(), [3]);
        assert!(start().is_empty());

        // An edit that leaves nothing of that behind, by an agent.
        let mut session =
            gwt_agent::Session::new(&fixture.worktrees[4], "w4", gwt_agent::AgentId::ClaudeCode);
        session.last_activity_at = UtcTimestamp::now();
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        assert_eq!(start(), [4]);
        assert!(start().is_empty());
        let mut cache = WorktreeStatusCache::default();
        cache.begin_scan(&nothing_watched, &fixture.repo);
        let in_use = cache.dirty(&nothing_watched, &fixture.worktrees[4], true, || Ok(true));
        assert!(in_use.unwrap());
        cache.save();
        assert_eq!(start(), [4], "it was at work when gwt stopped");

        // A setting for all of them, though nothing watched or asked Git.
        fs::create_dir(git.join("info")).unwrap();
        fs::write(git.join("info/exclude"), "*.log\n").unwrap();
        assert_eq!(start().len(), 5);
        assert!(start().is_empty());

        // What cannot be read is no answer, and what was not there is none.
        fs::write(kept_in(&fixture.repo), "{").unwrap();
        assert_eq!(start().len(), 5);
    }

    /// Both have the same `origin`, so that they are one project to gwt.
    #[test]
    fn two_clones_of_one_repository_keep_their_own_answers() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let clones = ["a", "b"].map(|name| {
            let folder = temp.path().join(name);
            fs::create_dir(&folder).unwrap();
            let clone = fixture(&folder, 3);
            let origin = "[remote \"origin\"]\n\turl = https://github.com/example/shared.git\n";
            fs::write(clone.repo.join(".git/config"), origin).unwrap();
            clone
        });
        let folder = |clone: &Fixture| gwt_core::paths::gwt_project_dir_for_repo_path(&clone.repo);
        assert_eq!(folder(&clones[0]), folder(&clones[1]));
        // While a clone is watched, it forgets what is no worktree of its own.
        let start = |clone: &Fixture| {
            let mut inputs = WorkScanInputs::default();
            inputs.observe_roots(&clone.repo, &clone.worktrees).unwrap();
            clone.scan(&mut WorktreeStatusCache::default(), &inputs)
        };
        for clone in &clones {
            assert_eq!(start(clone), [0, 1, 2]);
        }
        for clone in &clones {
            assert!(start(clone).is_empty());
        }

        // The file that both wrote before still counts at the first start.
        let own = kept_in(&clones[0].repo);
        fs::rename(&own, own.with_file_name(FORMER_FILE_NAME)).unwrap();
        assert!(start(&clones[0]).is_empty());
    }

    /// A shell leaves no record of its work, and it may have gone on.
    #[test]
    fn an_answer_from_while_something_ran_there_ends_with_it() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let fixture = fixture(temp.path(), 1);
        let nothing_watched = WorkScanInputs::default();
        let mut cache = WorktreeStatusCache::default();
        cache.begin_scan(&nothing_watched, &fixture.repo);
        let at_work = cache.dirty(&nothing_watched, &fixture.worktrees[0], true, || Ok(true));
        assert!(at_work.unwrap());
        assert_eq!(fixture.scan(&mut cache, &nothing_watched), [0]);
        assert!(fixture.scan(&mut cache, &nothing_watched).is_empty());
    }

    #[test]
    fn a_failed_question_is_asked_again_and_costs_no_other_answer() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let fixture = fixture(temp.path(), 3);
        let nothing_watched = WorkScanInputs::default();
        let mut cache = WorktreeStatusCache::default();
        fixture.scan(&mut cache, &nothing_watched);
        let index = fixture.repo.join(".git/worktrees/w0/index");
        fs::write(index, "staged").unwrap();
        cache.begin_scan(&nothing_watched, &fixture.repo);
        let refused = || Err(gwt_core::GwtError::Git("status".to_owned()));
        let answer = cache.dirty(&nothing_watched, &fixture.worktrees[0], false, refused);
        assert!(answer.is_err());
        cache.save();
        assert_eq!(fixture.scan(&mut cache, &nothing_watched), [0]);
    }

    /// After a night all answers are old at once.
    #[test]
    fn old_answers_are_renewed_a_few_at_a_time() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = ScopedGwtHome::set(temp.path());
        let fixture = fixture(temp.path(), RENEWALS_PER_SCAN + 3);
        let nothing_watched = WorkScanInputs::default();
        let mut cache = WorktreeStatusCache::default();
        fixture.scan(&mut cache, &nothing_watched);
        for verdict in cache.verdicts.values_mut() {
            verdict.kept.measured_at = UtcTimestamp::default();
        }
        // No agent worked there, which the time of the answer says otherwise.
        assert_eq!(
            fixture.scan(&mut cache, &nothing_watched).len(),
            RENEWALS_PER_SCAN
        );
        assert!(!cache.is_settled());
        assert_eq!(fixture.scan(&mut cache, &nothing_watched).len(), 3);
        assert!(fixture.scan(&mut cache, &nothing_watched).is_empty());
        assert_ne!(
            verdict_lifetime(Path::new("one")),
            verdict_lifetime(Path::new("two"))
        );
    }
}
