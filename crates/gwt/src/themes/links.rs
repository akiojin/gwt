//! Which theme an Issue sits under (SPEC gui/theme-management FR-012 to
//! FR-017).
//!
//! GitHub holds the answer as the Issue's sub-issue parent; nothing about it
//! is kept here. Every write reads the current parent first, so running the
//! same request again after a failure changes nothing twice.

use std::num::NonZeroU64;

use gwt_github::{
    client::{IssuePlacement, IssueSnapshot},
    ApiError, IssueClient, IssueNumber, IssueState,
};
use serde::{Deserialize, Serialize};

use super::ThemeRefusal;
use crate::session_launch::NAMED_ACTIVITY_PREFIX;

pub const THEME_CHECK_RECOVERY: &str = r#"A PM registration requires params.theme_check, so no Issue is left outside the themes unnoticed. Record the theme of the request first (`pm.theme.record`) or pick one from `pm.theme.list`, then pass {"theme":123}. For work that belongs to no theme: {"theme":null,"reason":"why it belongs to no theme"}."#;

/// The theme the PM registers an Issue under, or why it has none.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueThemeCheck {
    // The key is mandatory: leaving the theme out is not a decision.
    #[serde(deserialize_with = "required_theme")]
    pub theme: Option<NonZeroU64>,
    #[serde(default)]
    pub reason: Option<String>,
}

fn required_theme<'de, D>(deserializer: D) -> Result<Option<NonZeroU64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<NonZeroU64>::deserialize(deserializer)
}

impl IssueThemeCheck {
    pub fn validate(&self) -> Result<(), String> {
        if self.theme.is_none()
            && self
                .reason
                .as_deref()
                .is_none_or(|reason| reason.trim().is_empty())
        {
            return Err(format!(
                "theme_check.reason is required when theme is null. {THEME_CHECK_RECOVERY}"
            ));
        }
        Ok(())
    }
}

/// What a link request came to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThemeLink {
    pub theme: u64,
    pub issue: u64,
    /// `false` when GitHub already had it that way.
    pub changed: bool,
    /// The theme the Issue was moved out of.
    pub moved_from: Option<u64>,
}

/// Refuse a number Issues cannot be put under: only an open theme of this
/// repository takes Issues, and a theme never sits under another one.
pub fn check_theme(client: &dyn IssueClient, theme: u64) -> Result<(), ThemeRefusal> {
    let placement = placement(client, theme)?;
    if !placement.is_theme() {
        return Err(ThemeRefusal(format!(
            "Issue #{theme} is not a theme of this project. Pick one from pm.theme.list, or record the theme first with pm.theme.record."
        )));
    }
    if placement.state == IssueState::Closed {
        return Err(ThemeRefusal(format!(
            "Theme #{theme} is closed, so no Issue was put under it."
        )));
    }
    if let Some(parent) = placement.parent {
        return Err(ThemeRefusal(format!(
            "Issue #{theme} sits under #{} itself, so it is not a theme. Put the Issue under the theme.",
            parent.number.0
        )));
    }
    Ok(())
}

/// The theme an Issue sits under, if any.
pub fn theme_of(client: &dyn IssueClient, issue: u64) -> Result<Option<u64>, ThemeRefusal> {
    parent_theme(&placement(client, issue)?)
}

/// Put an existing Issue under a theme. An Issue under another theme moves
/// only when `from` names that theme, so a stale view never moves it.
pub fn link_issue(
    client: &dyn IssueClient,
    theme: u64,
    issue: u64,
    from: Option<u64>,
) -> Result<ThemeLink, ThemeRefusal> {
    if theme == issue {
        return Err(ThemeRefusal(format!(
            "#{theme} cannot be put under itself."
        )));
    }
    let placement = placement(client, issue)?;
    let current = parent_theme(&placement)?;
    if current == Some(theme) {
        return Ok(ThemeLink {
            theme,
            issue,
            changed: false,
            moved_from: None,
        });
    }
    if placement.is_theme() {
        return Err(ThemeRefusal(format!(
            "Issue #{issue} is a theme itself, and a theme never sits under another one."
        )));
    }
    if let Some(current) = current.filter(|current| from != Some(*current)) {
        return Err(ThemeRefusal(format!(
            "Issue #{issue} already sits under #{current}. To move it, pass from: {current}."
        )));
    }
    check_theme(client, theme)?;
    client
        .add_sub_issue(IssueNumber(theme), IssueNumber(issue), current.is_some())
        .map_err(write_refusal)?;
    Ok(ThemeLink {
        theme,
        issue,
        changed: true,
        moved_from: current,
    })
}

/// Take an Issue out from under the theme it was put under by mistake. The
/// Issue itself stays as it is.
pub fn unlink_issue(
    client: &dyn IssueClient,
    theme: u64,
    issue: u64,
) -> Result<ThemeLink, ThemeRefusal> {
    let current = parent_theme(&placement(client, issue)?)?;
    if let Some(other) = current.filter(|current| *current != theme) {
        return Err(ThemeRefusal(format!(
            "Issue #{issue} sits under #{other}, not #{theme}, so nothing was changed."
        )));
    }
    if current.is_some() {
        client
            .remove_sub_issue(IssueNumber(theme), IssueNumber(issue))
            .map_err(write_refusal)?;
    }
    Ok(ThemeLink {
        theme,
        issue,
        changed: current.is_some(),
        moved_from: None,
    })
}

/// Whether an Issue is in a theme already, and in another one than `theme`.
pub fn sits_in_another_theme(
    client: &dyn IssueClient,
    issue: u64,
    theme: u64,
) -> Result<bool, ThemeRefusal> {
    let parent = placement(client, issue)?.parent;
    Ok(parent.is_some_and(|parent| !parent.in_repository || parent.number.0 != theme))
}

fn placement(client: &dyn IssueClient, number: u64) -> Result<IssuePlacement, ThemeRefusal> {
    client
        .fetch_issue_placement(IssueNumber(number))
        .map_err(|error| match error {
            ApiError::NotFound(_) => ThemeRefusal(format!(
                "Issue #{number} was not found in this project's repository."
            )),
            other => other.into(),
        })
}

/// GitHub's own reason, such as its limit of issues under one parent.
fn write_refusal(error: ApiError) -> ThemeRefusal {
    match error {
        ApiError::Unexpected(reason) => {
            ThemeRefusal(format!("GitHub refused the change: {reason}"))
        }
        other => other.into(),
    }
}

fn parent_theme(placement: &IssuePlacement) -> Result<Option<u64>, ThemeRefusal> {
    match &placement.parent {
        Some(parent) if !parent.in_repository => Err(ThemeRefusal(format!(
            "Issue {} sits under {}#{}, in another repository. Change it on GitHub.",
            placement.number, parent.repository, parent.number.0
        ))),
        parent => Ok(parent.as_ref().map(|parent| parent.number.0)),
    }
}

/// The open Issue an earlier, interrupted registration already created: same
/// title and same body. GitHub offers no way to make a create repeatable, so
/// a registration looks for its own result before it writes.
pub fn find_registered_issue(
    client: &dyn IssueClient,
    title: &str,
    body: &str,
) -> Result<Option<IssueSnapshot>, ApiError> {
    Ok(client
        .list_recent_open_issues()?
        .into_iter()
        .find(|issue| issue.title.trim() == title.trim() && same_body(&issue.body, body)))
}

/// Compare the text alone: GitHub may return CRLF, and the writer's record
/// that gwt appends differs from one session to the next.
fn same_body(left: &str, right: &str) -> bool {
    let text = |body: &str| {
        let body = body.replace("\r\n", "\n");
        body.split(NAMED_ACTIVITY_PREFIX)
            .next()
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    text(left) == text(right)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_github::client::{fake::FakeIssueClient, THEME_LABEL};

    fn client() -> FakeIssueClient {
        let client = FakeIssueClient::new();
        for (title, label) in [
            ("Theme A", Some(THEME_LABEL)),
            ("Theme B", Some(THEME_LABEL)),
            ("Work", None),
            ("Plain", None),
        ] {
            let labels: Vec<_> = label.into_iter().map(str::to_string).collect();
            client.create_issue(title, "body", &labels).unwrap();
        }
        client
    }

    fn issues_under(client: &FakeIssueClient, theme: u64) -> Vec<u64> {
        client
            .list_themes()
            .unwrap()
            .themes
            .iter()
            .filter(|listed| listed.number.0 == theme)
            .flat_map(|listed| listed.sub_issues.iter().map(|issue| issue.number.0))
            .collect()
    }

    fn writes(client: &FakeIssueClient) -> usize {
        client
            .call_log()
            .iter()
            .filter(|call| call.contains("_sub_issue:"))
            .count()
    }

    #[test]
    fn an_issue_put_under_a_theme_is_listed_there_and_repeating_it_writes_nothing() {
        let client = client();

        let linked = link_issue(&client, 1, 3, None).unwrap();

        assert!(linked.changed);
        assert_eq!(issues_under(&client, 1), vec![3]);
        assert!(!link_issue(&client, 1, 3, None).unwrap().changed);
        assert_eq!(writes(&client), 1);
    }

    #[test]
    fn an_issue_moves_only_when_its_current_theme_is_named() {
        let client = client();
        link_issue(&client, 1, 3, None).unwrap();

        let refusal = link_issue(&client, 2, 3, None).unwrap_err();
        assert!(refusal.0.contains("from: 1"), "{}", refusal.0);
        assert!(link_issue(&client, 2, 3, Some(9)).is_err());
        assert_eq!(issues_under(&client, 1), vec![3]);

        let moved = link_issue(&client, 2, 3, Some(1)).unwrap();
        assert_eq!(moved.moved_from, Some(1));
        assert!(issues_under(&client, 1).is_empty());
        assert_eq!(issues_under(&client, 2), vec![3]);
        // The move already happened: the same request is settled.
        assert!(!link_issue(&client, 2, 3, Some(1)).unwrap().changed);
    }

    #[test]
    fn an_issue_is_taken_out_only_of_the_theme_it_sits_under() {
        let client = client();
        link_issue(&client, 1, 3, None).unwrap();

        assert!(unlink_issue(&client, 2, 3).is_err());
        assert_eq!(issues_under(&client, 1), vec![3]);
        assert!(unlink_issue(&client, 1, 3).unwrap().changed);
        assert!(issues_under(&client, 1).is_empty());
        assert!(!unlink_issue(&client, 1, 3).unwrap().changed);
    }

    #[test]
    fn only_an_open_theme_takes_issues_and_a_theme_never_sits_under_another() {
        let client = client();
        // Not a theme, a theme under a theme, itself, unknown.
        for (theme, issue) in [(4, 3), (1, 2), (1, 1), (99, 3), (1, 99)] {
            assert!(
                link_issue(&client, theme, issue, None).is_err(),
                "#{issue} under #{theme}"
            );
        }
        let unknown = link_issue(&client, 99, 3, None).unwrap_err();
        assert!(unknown.0.contains("#99 was not found"), "{}", unknown.0);
        client
            .set_state(IssueNumber(2), IssueState::Closed, None)
            .unwrap();
        assert!(link_issue(&client, 2, 3, None)
            .unwrap_err()
            .0
            .contains("closed"));
        assert_eq!(writes(&client), 0);
    }

    #[test]
    fn a_failed_write_leaves_the_issue_where_it_was_and_can_be_repeated() {
        let client = client();
        client.fail_next_sub_issue_write(ApiError::Network("down".into()));

        assert!(link_issue(&client, 1, 3, None).is_err());
        assert!(issues_under(&client, 1).is_empty());
        assert!(link_issue(&client, 1, 3, None).unwrap().changed);
        assert_eq!(issues_under(&client, 1), vec![3]);
    }

    #[test]
    fn an_interrupted_registration_finds_its_own_issue_whoever_signed_it() {
        let client = FakeIssueClient::new();
        let signed = |session: &str| {
            format!("Do it.\r\n\r\n{NAMED_ACTIVITY_PREFIX}{{\"session\":\"{session}\"}} -->\r\n")
        };
        let created = client.create_issue("Work", &signed("one"), &[]).unwrap();

        let find = |title: &str, body: &str| {
            find_registered_issue(&client, title, body)
                .unwrap()
                .map(|issue| issue.number)
        };
        assert_eq!(find("Work", &signed("two")), Some(created.number));
        assert_eq!(find("Work", "Do it."), Some(created.number));
        assert_eq!(find("Work", "Do it. Then more."), None);
        assert_eq!(find("Other work", "Do it."), None);

        client
            .set_state(created.number, IssueState::Closed, None)
            .unwrap();
        assert_eq!(find("Work", "Do it."), None, "finished work is not a retry");
    }

    #[test]
    fn a_theme_check_names_a_theme_or_the_reason_for_none() {
        let check = |json: serde_json::Value| {
            serde_json::from_value::<IssueThemeCheck>(json)
                .map_err(|error| error.to_string())
                .and_then(|check| check.validate())
        };
        assert!(check(serde_json::json!({"theme": 7})).is_ok());
        assert!(check(serde_json::json!({"theme": null, "reason": "A stray defect"})).is_ok());
        for refused in [
            serde_json::json!({}),
            serde_json::json!({"theme": 0}),
            serde_json::json!({"theme": null}),
            serde_json::json!({"theme": null, "reason": " "}),
            serde_json::json!({"theme": 7, "unexpected": true}),
        ] {
            assert!(check(refused.clone()).is_err(), "{refused}");
        }
    }
}
