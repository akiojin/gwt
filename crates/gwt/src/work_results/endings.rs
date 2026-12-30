//! The one notice that a task ended (notification-toast-center FR-046).
//!
//! A pull request that says `Closes #N` closes its Issue on GitHub. The
//! scheduler then either sees the merge while the Issue still reads as open, or
//! sees the closed Issue first and lets go of the task, and tells nothing. So a
//! merge is written down here, and the task has ended once the Issue is closed
//! too. Whoever tells it first writes that down as well.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex, PoisonError},
    time::SystemTime,
};

use gwt_core::timestamp::UtcTimestamp;

use super::{append, closed_in, path, read, Event, Line};
use crate::scheduler_worker::SchedulerDaemonPayload;

/// An end that is told later than this is no news. It also bounds how long a
/// second notice of the same end is held back.
const NEWS_FOR_SECS: i64 = 60 * 60;

/// GitHub's clock and this one differ, and a scan takes a while.
const SEEN_WITHIN_SECS: i64 = 2 * 60;

/// One pull request that brought the work of a task in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SeenMerge {
    pub issue_number: u64,
    pub pr_number: u64,
    /// When GitHub says that it was merged.
    pub merged_at: Option<String>,
}

/// A merge whose end nobody told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Untold {
    pr_number: u64,
    seen_at: UtcTimestamp,
    merged_at: UtcTimestamp,
}

/// What the results file says about the ends of tasks, by Issue.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Ends {
    untold: BTreeMap<u64, Untold>,
    /// When each other end was told.
    told: BTreeMap<u64, UtcTimestamp>,
}

fn ends(lines: &[Line]) -> Ends {
    let mut ends = Ends::default();
    for line in lines {
        let number = line.issue_number;
        let Some(at) = UtcTimestamp::parse_rfc3339(&line.at) else {
            continue;
        };
        match &line.event {
            Event::MergeSeen {
                pr_number,
                merged_at,
                ..
            } => {
                // Who closed the task told its end before a scan saw the merge.
                if ends
                    .told
                    .get(&number)
                    .is_some_and(|told| is_news(*told, at))
                {
                    continue;
                }
                let merged_at = merged_at.as_deref().and_then(UtcTimestamp::parse_rfc3339);
                let merge = Untold {
                    pr_number: *pr_number,
                    seen_at: at,
                    merged_at: merged_at.unwrap_or(at),
                };
                ends.untold.insert(number, merge);
            }
            Event::EndTold => {
                ends.untold.remove(&number);
                ends.told.insert(number, at);
            }
            Event::Started { .. } => {
                ends.untold.remove(&number);
                ends.told.remove(&number);
            }
            _ => {}
        }
    }
    ends
}

/// Whether something of `at` is still news at `now`.
fn is_news(at: UtcTimestamp, now: UtcTimestamp) -> bool {
    (0..NEWS_FOR_SECS).contains(&now.whole_seconds_since(at))
}

/// gwt saw these pull requests merged. Every scan sees them again while
/// something still holds the Issue. One from before the work started belongs to
/// an earlier round.
pub(crate) fn merges_seen(project_root: &Path, merges: &[SeenMerge]) {
    if merges.is_empty() {
        return;
    }
    let lines = match read(project_root) {
        Ok(lines) => lines,
        Err(error) => {
            tracing::warn!(%error, "the merges of these tasks could not be recorded");
            return;
        }
    };
    for merge in merges {
        let own = || (lines.iter().rev()).filter(|line| line.issue_number == merge.issue_number);
        let known = own().any(|line| {
            matches!(line.event, Event::MergeSeen { pr_number, .. } if pr_number == merge.pr_number)
        });
        let started = own()
            .find(|line| matches!(line.event, Event::Started { .. }))
            .and_then(|line| UtcTimestamp::parse_rfc3339(&line.at));
        let merged_at = (merge.merged_at.as_deref()).and_then(UtcTimestamp::parse_rfc3339);
        let before = started
            .zip(merged_at)
            .is_some_and(|(started, at)| at < started);
        if known || before || started.is_none() {
            continue;
        }
        let event = Event::MergeSeen {
            pr_number: merge.pr_number,
            merged_at: merge.merged_at.clone(),
            worked_secs: super::scores::worked_secs(project_root, merge.issue_number),
        };
        note(project_root, merge.issue_number, event);
    }
}

/// The person or the Project Manager closed the task here, so its end needs no
/// other notice, also when its merge is seen only later.
pub(crate) fn told(project_root: &Path, issue_number: u64) {
    let worked_on = |line: &Line| {
        line.issue_number == issue_number && matches!(line.event, Event::Started { .. })
    };
    if read(project_root).is_ok_and(|lines| lines.iter().any(worked_on)) {
        note(project_root, issue_number, Event::EndTold);
    }
}

fn note(project_root: &Path, issue_number: u64, event: Event) {
    if let Err(error) = append(project_root, issue_number, event) {
        tracing::warn!(%error, issue_number, "the end of this task could not be recorded");
    }
}

/// The task that a notice of the scheduler says has ended, and whether that
/// notice tells of the closed Issue. The other one tells only of the merge.
fn ended_task(payload: &SchedulerDaemonPayload) -> Option<(u64, bool)> {
    let text = |key: &str| payload.payload.get(key)?.as_str();
    let number = payload.payload.get("issue_number")?.as_u64()?;
    let said = text("message")?.strip_prefix(&format!("Issue #{number} "))?;
    let closed = said.starts_with("closed after PR #");
    let ends = closed || said == "merged autonomously";
    (payload.event == "toast" && ends).then_some((number, closed))
}

/// What an open gwt was told about a project.
struct Kept {
    /// When it was first asked. What was merged before is no news to it.
    since: UtcTimestamp,
    file: PathBuf,
    /// Unset while the repository cannot be read.
    cache: Option<PathBuf>,
    read_at: Option<(u64, SystemTime)>,
    ends: Ends,
    /// Closed at the last look. The notice waits for the next one, so that
    /// whoever closed the Issue can tell it first.
    closed: BTreeSet<u64>,
}

static KEPT: LazyLock<Mutex<HashMap<PathBuf, Kept>>> = LazyLock::new(Mutex::default);

fn kept() -> std::sync::MutexGuard<'static, HashMap<PathBuf, Kept>> {
    KEPT.lock().unwrap_or_else(PoisonError::into_inner)
}

/// No gwt is open, so the next one starts afresh.
pub(crate) fn nobody_listens(project_root: &Path) {
    kept().remove(project_root);
}

/// Adds the ends that nobody told to what goes out to an open gwt, and takes
/// out a notice of an end that was told. It is asked every few seconds, so the
/// file is read only after it changed.
pub(crate) fn tell(project_root: &Path, payloads: &mut Vec<SchedulerDaemonPayload>) {
    // Not held while the files are read: other projects ask as well.
    let known = kept().remove(project_root);
    let mut kept_now = known.unwrap_or_else(|| Kept {
        since: UtcTimestamp::now(),
        file: path(project_root),
        cache: None,
        read_at: None,
        ends: Ends::default(),
        closed: BTreeSet::new(),
    });
    kept_now.tell(project_root, payloads);
    kept().insert(project_root.to_owned(), kept_now);
}

impl Kept {
    fn tell(&mut self, project_root: &Path, payloads: &mut Vec<SchedulerDaemonPayload>) {
        let stamp = std::fs::metadata(&self.file)
            .and_then(|file| Ok((file.len(), file.modified()?)))
            .ok();
        if stamp != self.read_at {
            match read(project_root) {
                Ok(lines) => (self.ends, self.read_at) = (ends(&lines), stamp),
                Err(error) => {
                    tracing::warn!(%error, "the ends of the tasks could not be read");
                    return;
                }
            }
        }
        let now = UtcTimestamp::now();
        payloads.retain(|payload| {
            let Some((number, closed)) = ended_task(payload) else {
                return true;
            };
            let told = self.ends.told.get(&number);
            if told.is_some_and(|at| is_news(*at, now)) {
                return false;
            }
            // A specification stays open for a while after its last pull
            // request, and its end is told once it is closed.
            let open = (self.cache(project_root))
                .and_then(|cache| crate::issue_cache::issue_is_open_in_cache(cache, number));
            if closed || open != Some(true) {
                self.was_told(project_root, number, now);
            }
            true
        });
        let news: Vec<(u64, u64)> = (self.ends.untold.iter())
            .filter(|(_, merge)| is_news(merge.seen_at, now))
            .filter(|(_, merge)| {
                self.since.whole_seconds_since(merge.merged_at) <= SEEN_WITHIN_SECS
            })
            .map(|(number, merge)| (*number, merge.pr_number))
            .collect();
        if news.is_empty() {
            self.closed.clear();
            return;
        }
        let Some(cache) = self.cache(project_root).map(Path::to_owned) else {
            return;
        };
        let is_closed = closed_in(&cache);
        let closed: Vec<(u64, u64)> = (news.into_iter())
            .filter(|(number, _)| is_closed(*number))
            .collect();
        drop(is_closed);
        let before = std::mem::replace(
            &mut self.closed,
            closed.iter().map(|(number, _)| *number).collect(),
        );
        for (number, pr_number) in closed {
            if !before.contains(&number) {
                continue;
            }
            self.was_told(project_root, number, now);
            payloads.push(SchedulerDaemonPayload {
                event: "toast".to_owned(),
                payload: serde_json::json!({
                    "level": "done",
                    "message": format!("Issue #{number} closed after PR #{pr_number} merged"),
                    "issue_number": number,
                }),
            });
        }
    }

    /// Looked up only when an end is in question.
    fn cache(&mut self, project_root: &Path) -> Option<&Path> {
        if self.cache.is_none() {
            self.cache = crate::issue_cache::issue_cache_root_for_repo_path(project_root);
        }
        self.cache.as_deref()
    }

    fn was_told(&mut self, project_root: &Path, number: u64, now: UtcTimestamp) {
        note(project_root, number, Event::EndTold);
        self.ends.untold.remove(&number);
        self.ends.told.insert(number, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::test_support::ScopedGwtHome;
    use serde_json::json;

    fn started() -> Event {
        serde_json::from_value(json!({ "event": "started", "tool": "claude" })).unwrap()
    }

    /// The Issue as the last read of GitHub saw it.
    fn cached(root: &Path, number: u64, state: &str) {
        let issue = crate::issue_cache::issue_cache_root_for_repo_path(root)
            .unwrap()
            .join(number.to_string());
        std::fs::create_dir_all(&issue).unwrap();
        std::fs::write(
            issue.join("meta.json"),
            json!({ "state": state }).to_string(),
        )
        .unwrap();
    }

    fn merged(root: &Path, issue_number: u64, pr_number: u64, merged_at: Option<UtcTimestamp>) {
        let merge = SeenMerge {
            issue_number,
            pr_number,
            merged_at: merged_at.map(|at| at.to_rfc3339()),
        };
        merges_seen(root, &[merge]);
    }

    fn ago(minutes: i64) -> UtcTimestamp {
        UtcTimestamp::now()
            .checked_add(time::Duration::minutes(-minutes))
            .unwrap()
    }

    fn toast(number: u64, message: &str) -> SchedulerDaemonPayload {
        SchedulerDaemonPayload {
            event: "toast".into(),
            payload: json!({ "level": "done", "message": message, "issue_number": number }),
        }
    }

    fn said(root: &Path, mut payloads: Vec<SchedulerDaemonPayload>) -> Vec<String> {
        tell(root, &mut payloads);
        let messages = payloads.iter().map(|payload| &payload.payload["message"]);
        messages
            .map(|text| text.as_str().unwrap().to_owned())
            .collect()
    }

    fn none(root: &Path) {
        for _ in 0..3 {
            assert_eq!(said(root, vec![]), [""; 0]);
        }
    }

    fn project(home: &Path) -> PathBuf {
        let root = home.join("repo");
        let git = |args: &[&str]| {
            let output = gwt_core::process::hidden_command("git")
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        };
        let path = root.to_str().unwrap();
        git(&["init", "-q", path]);
        let origin = "https://github.com/example/ends.git";
        git(&["-C", path, "remote", "add", "origin", origin]);
        root
    }

    const END: &str = "Issue #7 closed after PR #70 merged";

    /// AC-056: GitHub closed the Issue after the scan that saw the merge.
    #[test]
    fn a_task_that_github_closed_after_its_merge_is_told_once() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let root = project(home.path());
        append(&root, 7, started()).unwrap();
        cached(&root, 7, "open");
        none(&root);
        merged(&root, 7, 70, None);
        merged(&root, 7, 70, Some(ago(0)));
        assert_eq!(read(&root).unwrap().len(), 2, "one merge is one line");
        none(&root);

        cached(&root, 7, "closed");
        assert!(said(&root, vec![]).is_empty(), "who closed it comes first");
        assert_eq!(said(&root, vec![]), [END]);
        none(&root);
        // The scheduler comes to the same end in a scan of its own.
        let late = toast(7, "Issue #7 merged autonomously");
        assert!(said(&root, vec![late.clone()]).is_empty());
        nobody_listens(&root);
        assert!(said(&root, vec![late]).is_empty());
        none(&root);

        // The same task goes round once more. The old pull request is no end
        // of the new work.
        append(&root, 7, started()).unwrap();
        merged(&root, 7, 69, Some(ago(5)));
        none(&root);
        merged(&root, 7, 71, None);
        assert!(said(&root, vec![]).is_empty());
        assert_eq!(said(&root, vec![]), ["Issue #7 closed after PR #71 merged"]);
    }

    /// AC-056: a notice of another place stands for the end, whichever of the
    /// two gwt sees first.
    #[test]
    fn an_end_that_another_notice_tells_is_not_told_again() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let root = project(home.path());
        for number in [6, 7, 8, 9] {
            append(&root, number, started()).unwrap();
            cached(&root, number, "closed");
        }
        // Closed by the Project Manager or the person before the scan saw the
        // merge, and after it.
        told(&root, 6);
        for number in [6, 7, 8, 9] {
            merged(&root, number, number * 10, None);
        }
        let own = "Issue #7 merged autonomously";
        let other = "Issue #8 steering requested (1): look";
        assert_eq!(
            said(&root, vec![toast(7, own), toast(8, other)]),
            [own, other]
        );
        told(&root, 8);
        assert_eq!(said(&root, vec![]), ["Issue #9 closed after PR #90 merged"]);
        none(&root);
        // What gwt never worked on keeps no line.
        let lines = read(&root).unwrap().len();
        told(&root, 5);
        merged(&root, 5, 50, None);
        assert_eq!(read(&root).unwrap().len(), lines);
    }

    /// AC-056: a specification is merged first and closed later, by gwt or by
    /// GitHub. The merge alone is not its end.
    #[test]
    fn a_task_that_stays_open_after_its_merge_ends_when_it_is_closed() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let root = project(home.path());
        for number in [7, 8] {
            append(&root, number, started()).unwrap();
            cached(&root, number, "open");
            merged(&root, number, number * 10, None);
            let merge = format!("Issue #{number} merged autonomously");
            assert_eq!(said(&root, vec![toast(number, &merge)]), [merge]);
        }
        none(&root);
        // gwt closes the first one and says so.
        cached(&root, 7, "closed");
        assert_eq!(said(&root, vec![toast(7, END)]), [END]);
        none(&root);
        // GitHub closes the other one.
        cached(&root, 8, "closed");
        assert!(said(&root, vec![]).is_empty());
        assert_eq!(said(&root, vec![]), ["Issue #8 closed after PR #80 merged"]);
        none(&root);
    }

    /// AC-056: opening gwt again tells no old ends, neither what a scan wrote
    /// down before nor what was merged while no gwt was open.
    #[test]
    fn old_ends_are_not_told_when_gwt_opens_again() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let root = project(home.path());
        let mut text = String::new();
        for number in 1..=6 {
            cached(&root, number, "closed");
            for (at, event) in [
                (ago(90), started()),
                (
                    ago(30),
                    // What a gwt from before this wrote.
                    Event::Merged {
                        pr_number: number * 10,
                        merged_sha: "abc".into(),
                    },
                ),
                (
                    ago(30),
                    Event::MergeSeen {
                        pr_number: number * 10,
                        merged_at: None,
                        worked_secs: None,
                    },
                ),
            ] {
                // The last two were merged while gwt was closed.
                if number > 4 && !matches!(event, Event::Started { .. }) {
                    continue;
                }
                let line = Line {
                    issue_number: number,
                    at: at.to_rfc3339(),
                    event,
                };
                text += &(serde_json::to_string(&line).unwrap() + "\n");
            }
        }
        let file = path(&root);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        none(&root);
        merged(&root, 5, 50, Some(ago(20)));
        merged(&root, 6, 60, Some(ago(20)));
        none(&root);

        // One that ends now is told.
        cached(&root, 7, "closed");
        append(&root, 7, started()).unwrap();
        merged(&root, 7, 70, None);
        assert!(said(&root, vec![]).is_empty());
        assert_eq!(said(&root, vec![]), [END]);
    }
}
