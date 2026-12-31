//! Issue #7007 (C-36, C-60, C-69): the changes a person makes to one GitHub
//! Issue from the Issues screen: a new title or body, a comment, a close.
//!
//! Each change is written to GitHub first and the cache is rewritten from the
//! answer, so the screen never shows a change GitHub did not take. Errors are
//! the English sentences the screen shows.

use std::path::Path;

use gwt_github::{
    client::OwnerMutationError, ApiError, Cache, FetchResult, IssueClient, IssueNumber,
    IssueSnapshot, IssueState,
};
use serde::{Deserialize, Serialize};

use crate::{
    monitor_issue_state::notify_monitor_of_issue_state,
    scheduler_settlement::{
        certify_completion, post_delivery_warning, remove_closed_queue_label, retire_certification,
        settle_issue, IssueSettlement,
    },
};

/// GitHub refuses a longer title.
const TITLE_LIMIT: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IssueEdit {
    /// `previous` is the title the person saw, so a title changed elsewhere
    /// meanwhile is not overwritten.
    Rename {
        title: String,
        previous: String,
    },
    /// `previous` is the body the person saw, as in `Rename`.
    Body {
        body: String,
        previous: String,
    },
    Comment {
        body: String,
    },
    Close {
        reason: IssueCloseChoice,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueCloseChoice {
    /// The work is done. Needs the certified acceptance criteria (#8528).
    Completed,
    /// The work is given up.
    NotNeeded,
}

pub fn edit_issue(
    project_root: &Path,
    cache: &Cache,
    client: &dyn IssueClient,
    number: u64,
    edit: &IssueEdit,
) -> Result<(), String> {
    let number = IssueNumber(number);
    match edit {
        IssueEdit::Rename { title, previous } => rename(cache, client, number, title, previous),
        IssueEdit::Body { body, previous } => describe(cache, client, number, body, previous),
        IssueEdit::Comment { body } => comment(cache, client, number, body),
        IssueEdit::Close { reason } => close(project_root, cache, client, number, *reason),
    }
}

fn rename(
    cache: &Cache,
    client: &dyn IssueClient,
    number: IssueNumber,
    title: &str,
    previous: &str,
) -> Result<(), String> {
    let title = title.trim();
    if title.is_empty()
        || title.chars().any(char::is_control)
        || title.chars().count() > TITLE_LIMIT
    {
        return Err(format!(
            "Enter a title of 1–{TITLE_LIMIT} characters on one line."
        ));
    }
    let current = read(client, number)?;
    if current.title != previous && current.title != title {
        // Show the newer title, so the next attempt starts from it.
        store(cache, &current)?;
        return Err(format!(
            "The title was changed to \"{}\" meanwhile. Check it and try again.",
            current.title
        ));
    }
    let mut updated = if current.title == title {
        return store(cache, &current);
    } else {
        client
            .patch_title(number, title)
            .map_err(|error| refused("change the title", &error))?
    };
    // The answer to the write carries no comments.
    updated.comments = current.comments;
    store(cache, &updated)
}

/// The screen shows the body without its trailing blanks and with plain line
/// ends, so neither counts as a change made elsewhere.
fn as_shown(body: &str) -> String {
    body.replace("\r\n", "\n").trim_end().to_string()
}

fn describe(
    cache: &Cache,
    client: &dyn IssueClient,
    number: IssueNumber,
    body: &str,
    previous: &str,
) -> Result<(), String> {
    let body = as_shown(body);
    if body.is_empty() {
        return Err("Write a description first.".to_string());
    }
    let current = read(client, number)?;
    if gwt_github::body::is_spec_body(&current.body) {
        return Err(
            "gwt keeps this issue's description in sections. Ask the PM to change it.".to_string(),
        );
    }
    let shown = as_shown(&current.body);
    if shown == body {
        return store(cache, &current);
    }
    if shown != as_shown(previous) {
        store(cache, &current)?;
        return Err(
            "The description was changed meanwhile. Your text is still here: copy it, cancel, and make your change in the newer description."
                .to_string(),
        );
    }
    let mut updated = client
        .patch_body(number, &body)
        .map_err(|error| refused("change the description", &error))?;
    // The answer to the write carries no comments.
    updated.comments = current.comments;
    store(cache, &updated)
}

fn comment(
    cache: &Cache,
    client: &dyn IssueClient,
    number: IssueNumber,
    body: &str,
) -> Result<(), String> {
    let body = body.trim();
    if body.is_empty() {
        return Err("Write a comment first.".to_string());
    }
    client
        .create_comment_mutation(number, body)
        .map_err(|error| match error {
            OwnerMutationError::PreSubmit(error) => refused("post the comment", &error),
            OwnerMutationError::RemoteOutcomeUnknown(_) => {
                "GitHub did not confirm the comment. Reload the issue before you post it again."
                    .to_string()
            }
        })?;
    // The comment is on GitHub from here on: a failed read only leaves the
    // screen behind, and an error would invite a second post.
    if let Ok(current) = read(client, number) {
        let _ = store(cache, &current);
    }
    Ok(())
}

fn close(
    project_root: &Path,
    cache: &Cache,
    client: &dyn IssueClient,
    number: IssueNumber,
    reason: IssueCloseChoice,
) -> Result<(), String> {
    let current = read(client, number)?;
    if current.state == IssueState::Open {
        let settlement = match reason {
            IssueCloseChoice::NotNeeded => IssueSettlement::NotPlanned,
            IssueCloseChoice::Completed => {
                let completion = certify_completion(client, project_root, &current).map_err(|_| {
                    "This issue cannot be closed as done: its acceptance criteria are not all confirmed. Ask the PM to check them, or close it as not needed.".to_string()
                })?;
                // Issue #5043: the same check as every other completed close.
                post_delivery_warning(client, project_root, &current)
                    .map_err(|error| refused("close the issue", &error))?;
                IssueSettlement::Completed(completion)
            }
        };
        let completed = matches!(settlement, IssueSettlement::Completed(_));
        settle_issue(client, number, settlement)
            .map_err(|error| refused("close the issue", &error))?;
        crate::work_results::endings::told(project_root, number.0);
        retire_certification(project_root, number.0, completed);
    }
    // The Issue is closed on GitHub from here on, so what follows is repaired
    // by the next refresh and never reported as a failed close.
    let mut closed = read(client, number).unwrap_or(IssueSnapshot {
        state: IssueState::Closed,
        ..current
    });
    if let Err(error) = notify_monitor_of_issue_state(project_root, &closed) {
        tracing::warn!(issue = number.0, %error, "the scheduler was not told about a closed Issue");
    }
    if remove_closed_queue_label(client, &closed).unwrap_or(false) {
        closed = read(client, number).unwrap_or(closed);
    }
    store(cache, &closed)
}

fn read(client: &dyn IssueClient, number: IssueNumber) -> Result<IssueSnapshot, String> {
    match client.fetch(number, None) {
        Ok(FetchResult::Updated(snapshot)) => Ok(snapshot),
        Ok(FetchResult::NotModified) => Err("GitHub did not return the issue. Try again.".into()),
        Err(error) => Err(refused("read the issue", &error)),
    }
}

fn store(cache: &Cache, snapshot: &IssueSnapshot) -> Result<(), String> {
    cache
        .write_snapshot(snapshot)
        .map_err(|error| format!("GitHub was updated, but the local copy was not: {error}"))
}

fn refused(action: &str, error: &ApiError) -> String {
    match error {
        ApiError::PermissionDenied { .. } => {
            format!("GitHub did not {action}. It needs write access to the repository.")
        }
        other => format!("GitHub did not {action}: {other}"),
    }
}

#[cfg(test)]
mod tests {
    use gwt_core::test_support::ScopedGwtHome;
    use gwt_github::{FakeIssueClient, UpdatedAt};

    use super::*;

    fn fixture(
        title: &str,
        body: &str,
    ) -> (tempfile::TempDir, ScopedGwtHome, Cache, FakeIssueClient) {
        let home = tempfile::tempdir().unwrap();
        let guard = ScopedGwtHome::set(home.path());
        let cache = Cache::new(home.path().join("cache"));
        let client = FakeIssueClient::new();
        client.seed(IssueSnapshot {
            number: IssueNumber(7),
            author_login: None,
            title: title.to_string(),
            body: body.to_string(),
            labels: Vec::new(),
            state: IssueState::Open,
            updated_at: UpdatedAt::new("2026-12-01T00:00:00Z"),
            comments: Vec::new(),
        });
        (home, guard, cache, client)
    }

    fn apply(
        home: &Path,
        cache: &Cache,
        client: &FakeIssueClient,
        edit: IssueEdit,
    ) -> Result<(), String> {
        edit_issue(home, cache, client, 7, &edit)
    }

    fn cached(cache: &Cache) -> IssueSnapshot {
        cache.load_entry(IssueNumber(7)).unwrap().snapshot
    }

    #[test]
    fn a_title_is_changed_only_when_it_is_still_the_one_the_person_saw() {
        let (home, _guard, cache, client) = fixture("Old", "Body");
        let rename = |title: &str, previous: &str| IssueEdit::Rename {
            title: title.into(),
            previous: previous.into(),
        };
        apply(home.path(), &cache, &client, rename("  New  ", "Old")).unwrap();
        assert_eq!(cached(&cache).title, "New");

        let refusal = apply(home.path(), &cache, &client, rename("Mine", "Old")).unwrap_err();
        assert!(refusal.contains("\"New\" meanwhile"), "{refusal}");
        assert_eq!(cached(&cache).title, "New");
        assert!(apply(home.path(), &cache, &client, rename(" \n", "New")).is_err());
    }

    #[test]
    fn a_description_changed_elsewhere_meanwhile_is_not_overwritten() {
        let (home, _guard, cache, client) = fixture("Title", "One\r\ntwo\r\n");
        let describe = |body: &str, previous: &str| IssueEdit::Body {
            body: body.into(),
            previous: previous.into(),
        };
        apply(
            home.path(),
            &cache,
            &client,
            describe("One\nthree\n", "One\r\ntwo"),
        )
        .unwrap();
        assert_eq!(cached(&cache).body, "One\nthree");

        let refusal =
            apply(home.path(), &cache, &client, describe("Mine", "One\ntwo")).unwrap_err();
        assert!(refusal.contains("changed meanwhile"), "{refusal}");
        assert_eq!(cached(&cache).body, "One\nthree");
        assert!(apply(home.path(), &cache, &client, describe(" ", "One\nthree")).is_err());

        let managed = "<!-- gwt-spec id=7 version=1 -->\nBody";
        let (home, _guard, cache, client) = fixture("Title", managed);
        assert!(apply(home.path(), &cache, &client, describe("Mine", managed)).is_err());
        assert!(!client
            .call_log()
            .iter()
            .any(|call| call.starts_with("patch_body")));
    }

    #[test]
    fn a_posted_comment_is_read_back_into_the_cache_once() {
        let (home, _guard, cache, client) = fixture("Title", "Body");
        apply(
            home.path(),
            &cache,
            &client,
            IssueEdit::Comment {
                body: " Looks good \n".into(),
            },
        )
        .unwrap();
        let comments = cached(&cache).comments;
        assert_eq!(comments.len(), 1);
        assert_eq!(comments[0].body, "Looks good");
        assert!(apply(
            home.path(),
            &cache,
            &client,
            IssueEdit::Comment { body: " ".into() }
        )
        .is_err());
        assert_eq!(client.comments(IssueNumber(7)).len(), 1);
    }

    #[test]
    fn closing_as_done_keeps_the_certified_criteria_and_not_needed_does_not_ask_for_them() {
        let (home, _guard, cache, client) =
            fixture("Title", "## Acceptance criteria\n\n- [ ] AC-1: It works\n");
        let close = |reason| IssueEdit::Close { reason };
        let refusal = apply(
            home.path(),
            &cache,
            &client,
            close(IssueCloseChoice::Completed),
        )
        .unwrap_err();
        assert!(refusal.contains("acceptance criteria"), "{refusal}");
        assert!(matches!(
            client.fetch(IssueNumber(7), None).unwrap(),
            FetchResult::Updated(snapshot) if snapshot.state == IssueState::Open
        ));

        apply(
            home.path(),
            &cache,
            &client,
            close(IssueCloseChoice::NotNeeded),
        )
        .unwrap();
        assert_eq!(cached(&cache).state, IssueState::Closed);
        // A second press after a lost answer finds it closed.
        apply(
            home.path(),
            &cache,
            &client,
            close(IssueCloseChoice::NotNeeded),
        )
        .unwrap();
    }
}
