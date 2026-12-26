//! Adding a task from the Tasks screen (SPEC gui/theme-management FR-025): a
//! title, what is wanted, and the theme it belongs to.
//!
//! The PM registers tasks from the conversation on its own path
//! (`issue.create`). This one is for a person who already knows the task.

use std::sync::{Mutex, MutexGuard, PoisonError};

use gwt_github::{client::IssueSnapshot, Cache, IssueClient};
use serde::{Deserialize, Serialize};

use crate::themes::{
    check_theme, find_registered_issue, link_issue, sits_in_another_theme, ThemeRefusal,
};

/// GitHub refuses a longer title.
const TITLE_LIMIT: usize = 256;
/// GitHub takes 65,536 characters.
const BODY_LIMIT: usize = 60_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewTask {
    pub title: String,
    /// What is wanted and when it is done, in the person's own words.
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub theme: Option<u64>,
}

/// The task as it was added. Only a task that exists is one of these: what
/// went wrong after GitHub took it is a warning, never a reason to add it again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AddedTask {
    pub number: u64,
    pub title: String,
    pub theme: Option<u64>,
    pub warnings: Vec<String>,
    /// False for one that was there already.
    #[serde(skip)]
    pub created: bool,
}

/// Two pages, or two tries, that ask for the same task at the same time get
/// one: held from looking for it on GitHub until it is made.
pub(crate) fn one_at_a_time() -> MutexGuard<'static, ()> {
    static ADDING: Mutex<()> = Mutex::new(());
    ADDING.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn add_task(
    client: &dyn IssueClient,
    cache: &Cache,
    task: &NewTask,
) -> Result<AddedTask, ThemeRefusal> {
    let title = task.title.trim();
    if title.is_empty()
        || title.chars().any(char::is_control)
        || title.chars().count() > TITLE_LIMIT
    {
        return Err(ThemeRefusal(format!(
            "Enter a title of 1–{TITLE_LIMIT} characters on one line."
        )));
    }
    let body = task.body.replace("\r\n", "\n").trim().to_string();
    if body.chars().count() > BODY_LIMIT {
        return Err(ThemeRefusal(format!(
            "Write the description in {BODY_LIMIT} characters or fewer."
        )));
    }
    // The heading that a task goes by; words that have headings keep their own.
    let body = if body.is_empty() || body.lines().any(|line| line.starts_with('#')) {
        body
    } else {
        format!("## Purpose\n\n{body}\n")
    };
    if let Some(theme) = task.theme {
        // Before anything is written: a task is not left outside a theme that
        // was stopped meanwhile.
        check_theme(client, theme)?;
    }
    let adding = one_at_a_time();
    // A task whose answer was lost is the one that is meant by the same words,
    // unless another theme has it: there it is a task of its own.
    let registered = match (find_registered_issue(client, title, &body)?, task.theme) {
        (Some(issue), Some(theme)) if sits_in_another_theme(client, issue.number.0, theme)? => None,
        (found, _) => found,
    };
    let created = registered.is_none();
    let issue: IssueSnapshot = match registered {
        Some(issue) => issue,
        None => client.create_issue(title, &body, &[])?,
    };
    let number = issue.number.0;
    let mut warnings = Vec::new();
    if let Err(error) = cache.write_snapshot(&issue) {
        warnings.push(format!(
            "Task #{number} was added, but this computer could not save its copy: {error}. It appears after the next refresh."
        ));
    }
    let mut under = task.theme;
    let linked = task
        .theme
        .map(|theme| (theme, link_issue(client, theme, number, None)));
    drop(adding);
    if let Some((theme, Err(refusal))) = linked {
        under = None;
        warnings.push(format!(
            "Task #{number} was added, but not to theme #{theme}: {} Ask the PM to put it there.",
            refusal.0
        ));
    }
    Ok(AddedTask {
        number,
        title: issue.title,
        theme: under,
        warnings,
        created,
    })
}

#[cfg(test)]
mod tests {
    use gwt_github::{
        client::THEME_LABEL, ApiError, FakeIssueClient, FetchResult, IssueNumber, IssueState,
    };

    use super::*;

    fn fixture() -> (FakeIssueClient, tempfile::TempDir, Cache) {
        let client = FakeIssueClient::new();
        client
            .create_issue("Refresh", "Why.", &[THEME_LABEL.to_string()])
            .unwrap();
        let temp = tempfile::tempdir().unwrap();
        let cache = Cache::new(temp.path().to_path_buf());
        (client, temp, cache)
    }

    fn task(theme: Option<u64>) -> NewTask {
        NewTask {
            title: " Search the logs ".into(),
            body: "Find a word.\r\nDone when it is found.\n".into(),
            theme,
        }
    }

    fn created(client: &FakeIssueClient) -> usize {
        let log = client.call_log();
        log.iter()
            .filter(|call| call.starts_with("create_issue"))
            .count()
    }

    #[test]
    fn a_task_is_added_with_its_words_under_its_theme() {
        let (client, _temp, cache) = fixture();

        let added = add_task(&client, &cache, &task(Some(1))).unwrap();

        assert_eq!((added.number, added.theme), (2, Some(1)));
        assert!(added.warnings.is_empty(), "{:?}", added.warnings);
        let FetchResult::Updated(issue) = client.fetch(IssueNumber(2), None).unwrap() else {
            panic!("the task is readable");
        };
        assert_eq!(issue.title, "Search the logs");
        assert_eq!(
            issue.body,
            "## Purpose\n\nFind a word.\nDone when it is found.\n"
        );
        assert!(issue.labels.is_empty());
        assert_eq!(
            client.list_themes().unwrap().themes[0].sub_issues[0]
                .number
                .0,
            2
        );
        assert!(cache.load_entry(IssueNumber(2)).is_some());

        // The answer was lost and the person pressed again.
        let again = add_task(&client, &cache, &task(Some(1))).unwrap();
        assert_eq!(again.number, 2);
        assert_eq!(created(&client), 2, "the theme and one task");
    }

    #[test]
    fn the_same_words_under_another_theme_are_another_task() {
        let (client, _temp, cache) = fixture();
        client
            .create_issue("Speed", "Why.", &[THEME_LABEL.to_string()])
            .unwrap();
        let add = |theme| {
            let added = add_task(&client, &cache, &task(theme)).unwrap();
            assert!(added.warnings.is_empty(), "{:?}", added.warnings);
            (added.number, added.theme)
        };
        assert_eq!(add(Some(1)), (3, Some(1)));
        assert_eq!(add(Some(2)), (4, Some(2)));
        assert_eq!(add(Some(2)), (4, Some(2)), "pressed again");
    }

    #[test]
    fn two_pages_that_add_the_same_task_at_once_get_one() {
        let (client, _temp, cache) = fixture();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let added = add_task(&client, &cache, &task(Some(1))).unwrap();
                    assert_eq!((added.number, added.theme), (2, Some(1)));
                });
            }
        });
        assert_eq!(created(&client), 2, "the theme and one task");
    }

    #[test]
    fn nothing_is_added_when_the_title_or_the_theme_cannot_be_taken() {
        let (client, _temp, cache) = fixture();
        for title in [String::new(), "a\nb".into(), "x".repeat(257)] {
            let refusal = add_task(
                &client,
                &cache,
                &NewTask {
                    title,
                    ..task(None)
                },
            )
            .unwrap_err();
            assert!(refusal.0.contains("title"), "{}", refusal.0);
        }
        client
            .set_state(IssueNumber(1), IssueState::Closed, None)
            .unwrap();
        let refusal = add_task(&client, &cache, &task(Some(1))).unwrap_err();
        assert!(refusal.0.contains("closed"), "{}", refusal.0);
        assert_eq!(created(&client), 1, "only the theme");
    }

    #[test]
    fn a_task_that_misses_its_theme_is_still_added_and_says_so() {
        let (client, _temp, cache) = fixture();
        client.fail_next_sub_issue_write(ApiError::Unexpected("limit reached".into()));

        let added = add_task(&client, &cache, &task(Some(1))).unwrap();

        assert_eq!((added.number, added.theme), (2, None));
        assert_eq!(added.warnings.len(), 1);
        assert!(
            added.warnings[0].contains("not to theme #1")
                && added.warnings[0].contains("limit reached"),
            "{}",
            added.warnings[0]
        );
    }
}
