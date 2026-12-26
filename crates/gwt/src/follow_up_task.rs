//! What a person writes in a finished task becomes a new task that goes on
//! from it (SPEC gui/task-conversation-screen FR-027).
//!
//! GitHub first, then the local copy, the theme and the queue. A lost answer
//! or a second press finds the Issue the first one left and finishes it, so
//! the same words never make two tasks.

use std::{io, path::Path};

use gwt_core::timestamp::UtcTimestamp;
use gwt_github::{
    ApiError, Cache, FetchResult, IssueClient, IssueNumber, IssueSnapshot, IssueState,
};

use crate::themes::{find_registered_issue, link_issue};

const TITLE_CHARS: usize = 40;
const TEXT_LIMIT: usize = 32 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowUpTask {
    pub issue: IssueSnapshot,
    /// What could not be done although the task was made, for the person.
    pub warning: Option<String>,
}

/// Make the follow-up of `finished`, under the same theme and last in the
/// queue. Errors are the sentences the screen shows; after one of them no task
/// was made as far as gwt knows.
pub fn add_follow_up_task(
    project_root: &Path,
    cache: &Cache,
    client: &dyn IssueClient,
    finished: u64,
    text: &str,
) -> Result<FollowUpTask, String> {
    let text = text.trim();
    if text.is_empty() || text.contains('\0') {
        return Err("Write what the next task is for.".into());
    }
    if text.len() > TEXT_LIMIT {
        return Err("This text is too long. Put it in a file and name the file.".into());
    }
    let refused = |error: ApiError| format!("No new task was made: {error}");
    let before = match client.fetch(IssueNumber(finished), None).map_err(refused)? {
        FetchResult::Updated(issue) => issue,
        FetchResult::NotModified => {
            return Err("GitHub did not return the finished task. Try again.".into())
        }
    };
    if before.state == IssueState::Open && !merged(project_root, finished) {
        return Err(format!(
            "Task #{finished} is not finished, so its agent can still take this."
        ));
    }

    let title = follow_up_title(text);
    let body = format!("## Purpose\n\n{text}\n\nFollows up #{finished}.\n");
    let adding = crate::task_registration::one_at_a_time();
    let issue = match find_registered_issue(client, &title, &body).map_err(refused)? {
        Some(issue) => issue,
        None => {
            let issue = client.create_issue(&title, &body, &[]).map_err(refused)?;
            crate::work_results::record_created(project_root, issue.number.0);
            issue
        }
    };
    drop(adding);
    // From here on the task exists: what fails is said, not returned.
    let number = issue.number.0;
    let mut missing = Vec::new();
    if let Err(error) = cache.write_snapshot(&issue) {
        missing.push(format!("The local copy was not saved: {error}."));
    }
    if let Err(error) = put_under_the_same_theme(client, finished, number) {
        missing.push(format!("It is under no theme: {error}"));
    }
    if let Err(error) = queue_last(project_root, number) {
        missing.push(format!("It is not in the queue: {error}."));
    }
    Ok(FollowUpTask {
        issue,
        warning: (!missing.is_empty()).then(|| missing.join(" ")),
    })
}

/// Its pull request is in, so its agent is done although the Issue is open.
fn merged(project_root: &Path, issue: u64) -> bool {
    crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(project_root))
        .is_ok_and(|prefs| prefs.merged_issues.contains(&issue))
}

/// The first sentence, as a title that fits a row.
fn follow_up_title(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    let end = line
        .char_indices()
        .find(|(at, sign)| {
            let after = &line[at + sign.len_utf8()..];
            matches!(sign, '。' | '！' | '？')
                || matches!(sign, '.' | '!' | '?') && after.starts_with(' ')
        })
        .map_or(line.len(), |(at, sign)| match sign {
            '。' | '.' => at,
            // The sign is part of what was meant.
            _ => at + sign.len_utf8(),
        });
    let sentence = match line[..end].trim() {
        "" => line,
        sentence => sentence,
    };
    if sentence.chars().count() <= TITLE_CHARS {
        return sentence.to_string();
    }
    let kept: String = sentence.chars().take(TITLE_CHARS - 1).collect();
    format!("{}…", kept.trim_end())
}

/// A theme that was closed since takes no more tasks; that is no failure.
fn put_under_the_same_theme(
    client: &dyn IssueClient,
    finished: u64,
    issue: u64,
) -> Result<(), String> {
    let placement = client
        .fetch_issue_placement(IssueNumber(finished))
        .map_err(|error| error.to_string())?;
    let Some(theme) = placement.parent.filter(|parent| parent.in_repository) else {
        return Ok(());
    };
    let state = client
        .fetch_issue_placement(theme.number)
        .map_err(|error| error.to_string())?
        .state;
    if state == IssueState::Closed {
        return Ok(());
    }
    link_issue(client, theme.number.0, issue, None)
        .map(|_| ())
        .map_err(|refusal| refusal.0)
}

fn queue_last(project_root: &Path, issue: u64) -> io::Result<()> {
    let now = UtcTimestamp::now().to_rfc3339_seconds();
    crate::try_mutate_scheduler_prefs(
        &crate::scheduler_prefs_path_for_repo_path(project_root),
        |prefs| {
            let mut monitor =
                crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs.clone());
            monitor.terminal_queue_push(&[issue], "operator", &now);
            *prefs = monitor.prefs();
            Ok(())
        },
    )
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::test_support::ScopedGwtHome;
    use gwt_github::{
        client::{IssueCloseReason, THEME_LABEL},
        FakeIssueClient,
    };

    #[test]
    fn the_title_is_the_first_sentence() {
        for (text, title) in [
            ("印刷も直してください。急ぎません。", "印刷も直してください"),
            ("Fix the print view. No hurry.", "Fix the print view"),
            ("Bump to v1.2.3 now", "Bump to v1.2.3 now"),
            ("これで全部？\n続きがあれば", "これで全部？"),
            ("。", "。"),
        ] {
            assert_eq!(follow_up_title(text), title);
        }
        let long = follow_up_title(&"あ".repeat(60));
        assert_eq!(long.chars().count(), TITLE_CHARS);
        assert!(long.ends_with('…'));
    }

    fn prefs_have_queue_time(root: &Path, issue: u64) -> bool {
        crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(root))
            .unwrap()
            .queued_here_at(issue)
            .is_some_and(|at| gwt_core::timestamp::UtcTimestamp::parse_rfc3339(&at).is_some())
    }

    /// SPEC gui/task-conversation-screen AC-024.
    #[test]
    fn words_in_a_finished_task_make_one_task_under_its_theme_at_the_end() {
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path());
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let cache = Cache::new(temp.path().join("cache"));
        let client = FakeIssueClient::new();
        let make = |title: &str, labels: &[String]| {
            client.create_issue(title, "body", labels).unwrap().number.0
        };
        let theme = make("Theme", &[THEME_LABEL.to_string()]);
        let task = make("Work", &[]);
        let other = make("Other", &[]);
        link_issue(&client, theme, task, None).unwrap();
        queue_last(&root, other).unwrap();
        let add = || {
            add_follow_up_task(
                &root,
                &cache,
                &client,
                task,
                " 印刷も直してください。\n急ぎません。 ",
            )
        };

        let open = add().unwrap_err();
        assert!(open.contains("not finished"), "{open}");
        client
            .set_state(
                IssueNumber(task),
                IssueState::Closed,
                Some(IssueCloseReason::Completed),
            )
            .unwrap();

        let made = add().unwrap();
        assert_eq!(made.warning, None);
        assert_eq!(made.issue.title, "印刷も直してください");
        assert!(made.issue.body.contains("急ぎません。"));
        assert!(made.issue.body.contains(&format!("Follows up #{task}.")));
        let again = add().unwrap();
        assert_eq!(again.issue.number, made.issue.number, "a second press");

        let number = made.issue.number.0;
        let parent = client
            .fetch_issue_placement(IssueNumber(number))
            .unwrap()
            .parent
            .unwrap();
        assert_eq!(parent.number.0, theme);
        let prefs =
            crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(&root)).unwrap();
        let monitor = crate::SchedulerState::with_prefs(Default::default(), prefs);
        let queue: Vec<_> = monitor
            .status_view()
            .terminal_queue
            .iter()
            .map(|entry| entry.number)
            .collect();
        assert_eq!(queue, [other, number]);
        assert!(prefs_have_queue_time(&root, number));
        let added = std::fs::read_to_string(
            crate::scheduler_prefs_path_for_repo_path(&root).with_file_name("work-results.jsonl"),
        )
        .unwrap();
        assert_eq!(added.matches("\"created\"").count(), 1, "{added}");
    }

    /// Two pages, or a second try after a lost connection.
    #[test]
    fn the_same_words_sent_twice_at_once_make_one_task() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let cache = Cache::new(temp.path().join("cache"));
        let client = FakeIssueClient::new();
        let task = client.create_issue("Work", "body", &[]).unwrap().number;
        client
            .set_state(task, IssueState::Closed, Some(IssueCloseReason::Completed))
            .unwrap();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let _home = ScopedGwtHome::set(temp.path());
                    let made =
                        add_follow_up_task(&root, &cache, &client, task.0, "Fix the print view")
                            .unwrap();
                    assert_eq!(made.issue.number.0, task.0 + 1);
                });
            }
        });
    }
}
