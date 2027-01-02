//! What the Project Manager needs to decide which theme and which request a
//! message belongs to, so that it does not read both lists for every message
//! (pm-agent FR-227).
//!
//! Only what this machine holds already: nothing here waits for the network,
//! and a list that cannot be read in time is left out.

use std::{
    path::{Path, PathBuf},
    sync::mpsc,
    time::Duration,
};

use gwt_core::{
    deadline_budget::DeadlineBudget,
    operation_deadline::now,
    pm_request_tasks::{TaskStatus, TaskStore},
};

/// The PM has answered by then, and nobody waits for the end of the turn.
const BUDGET: DeadlineBudget = DeadlineBudget::new("PM_AT_HAND", Duration::from_secs(2));

const MAX_ROWS: usize = 20;
const TITLE_CHARS: usize = 60;

pub(super) fn themes_and_requests(worktree: &Path) -> Option<String> {
    let deadline = now() + BUDGET.resolve();
    let requests = TaskStore::for_repo(worktree);
    let issues = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(worktree);
    let (sender, receiver) = mpsc::sync_channel(2);
    std::thread::Builder::new()
        .name("pm-at-hand".into())
        .spawn(move || {
            let _ = sender.send(open_requests(&requests));
            let _ = sender.send(open_themes(issues));
        })
        .ok()?;
    let lists: Vec<String> = (0..2)
        .map_while(|_| {
            receiver
                .recv_timeout(deadline.saturating_duration_since(now()))
                .ok()
        })
        .flatten()
        .collect();
    (!lists.is_empty()).then(|| lists.join("\n"))
}

fn short(title: &str) -> String {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    match title.char_indices().nth(TITLE_CHARS) {
        Some((end, _)) => format!("{}…", &title[..end]),
        None => title,
    }
}

fn list(what: &str, rows: Vec<String>, more_in: &str) -> Option<String> {
    let more = rows.len().saturating_sub(MAX_ROWS);
    let rows: Vec<_> = rows.into_iter().take(MAX_ROWS).collect();
    (!rows.is_empty()).then(|| {
        let rest = if more > 0 {
            format!(" ({more} more in `{more_in}`)")
        } else {
            String::new()
        };
        format!("{what}: {}{rest}.", rows.join("; "))
    })
}

fn open_requests(store: &TaskStore) -> Option<String> {
    let state = store.read().ok()??;
    let rows = state
        .tasks
        .values()
        .rev()
        .filter(|task| {
            task.parent_id.is_none()
                && !matches!(task.status, TaskStatus::Completed | TaskStatus::Cancelled)
        })
        .map(|task| {
            let issues: Vec<_> = (task.draft.issue_numbers.iter())
                .map(|number| format!("#{number}"))
                .collect();
            format!(
                "`{}` {}{}",
                task.draft.id,
                short(&task.draft.title),
                if issues.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", issues.join(", "))
                }
            )
        })
        .collect();
    list("Open requests", rows, "pm.request_tasks.read")
}

fn open_themes(issues: PathBuf) -> Option<String> {
    let summaries = gwt_github::Cache::new(issues).list_summaries().ok()?;
    let mut themes: Vec<_> = summaries
        .iter()
        .filter(|issue| {
            issue.state == gwt_github::IssueState::Open
                && (issue.labels.iter()).any(|label| label == gwt_github::client::THEME_LABEL)
        })
        .collect();
    themes.sort_by(|one, other| other.updated_at.cmp(&one.updated_at));
    let rows = themes
        .iter()
        .map(|theme| format!("#{} {}", theme.number, short(&theme.title)))
        .collect();
    list("Open themes", rows, "pm.theme.list")
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::test_support::ScopedGwtHome;

    #[test]
    fn the_open_themes_of_this_machine_are_named_and_nothing_else() {
        let _budget = gwt_core::deadline_budget::ScopedDeadlineBudget::hang_guard(&BUDGET);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        assert_eq!(themes_and_requests(&repo), None);
        let cache = gwt_github::Cache::new(
            crate::issue_cache::issue_cache_root_for_repo_path_or_detached(&repo),
        );
        let issue = |number, title: &str, labels: &[&str], state| gwt_github::IssueSnapshot {
            author_login: None,
            number: gwt_github::IssueNumber(number),
            title: title.into(),
            body: String::new(),
            labels: labels.iter().map(|label| label.to_string()).collect(),
            state,
            updated_at: gwt_github::UpdatedAt::new(format!("2027-01-0{number}T00:00:00Z")),
            comments: Vec::new(),
        };
        use gwt_github::IssueState::{Closed, Open};
        for issue in [
            issue(1, "Search in the log", &["gwt-theme"], Open),
            issue(2, &"Long ".repeat(40), &["gwt-theme"], Open),
            issue(3, "Work under a theme", &["bug"], Open),
            issue(4, "Done", &["gwt-theme"], Closed),
        ] {
            cache.write_snapshot(&issue).unwrap();
        }
        let named = themes_and_requests(&repo).unwrap();
        assert!(named.starts_with("Open themes: #2 Long"), "{named}");
        assert!(named.ends_with("…; #1 Search in the log."), "{named}");
    }
}
