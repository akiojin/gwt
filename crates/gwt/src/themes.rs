//! Themes: the screen of a project that groups Issues (Issue #7643, SPEC
//! #7007 T-025).
//!
//! A theme is a GitHub Issue that has sub-issues. How far a theme has come is
//! GitHub's own sub-issue summary, read each time the screen opens; nothing
//! about it is stored here. "Finished today" is the one figure built locally:
//! it counts the tasks that gwt's own record of finished work has for today.
//!
//! The PM records themes from the Home conversation (Issue #7644, SPEC #7007
//! T-026): a new theme is an Issue with [`THEME_LABEL`], a later decision is a
//! comment on it. The published marker supports retries, and the project-local
//! record links the theme to the conversation turn.

use gwt_core::timestamp::UtcTimestamp;
use gwt_github::client::THEME_LABEL;
use gwt_github::{
    client::{ThemeIssue, ThemeListing},
    ApiError, Cache, IssueClient, IssueNumber, IssueState,
};
use serde::{Deserialize, Serialize};

use crate::scheduler_settlement::{settle_issue, IssueSettlement};

mod ending;
pub use ending::{
    change_theme, checked_done_when, describe, finish_theme, restart, stop, theme_state,
    theme_words, unfinished, MetCondition, ThemeChange, ThemeState, ThemeWords,
};

mod links;
pub use links::{
    check_theme, find_registered_issue, link_issue, sits_in_another_theme, theme_of, unlink_issue,
    IssueThemeCheck, ThemeLink, THEME_CHECK_RECOVERY,
};

/// The longest theme description the list and the detail show.
const SUMMARY_MAX_CHARS: usize = 280;

/// What the Themes screen shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThemesView {
    pub themes: Vec<ThemeView>,
    /// The themes that were stopped or finished, the latest first. A deleted
    /// theme is not among them.
    pub ended: Vec<ThemeView>,
    /// The tasks that finished today, counted as the list of finished tasks and
    /// the list of projects do ([`crate::work_results::finished_since`]). The
    /// project's page adds it; unset when it could not be read.
    pub completed_today: Option<usize>,
    /// The repository has more open Issues than one listing reads.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThemeView {
    pub number: u64,
    pub title: String,
    /// The first paragraph of the Issue body, as plain text.
    pub summary: String,
    /// The same paragraph in full, for the edit form.
    pub purpose: String,
    /// What the theme is done when. Without any, it is done when every issue
    /// under it is.
    pub done_when: Vec<String>,
    /// What gwt last did to it: stopped, done, or open again and why.
    pub state: Option<ThemeState>,
    pub url: String,
    pub issues_total: u64,
    pub issues_completed: u64,
    /// Those of them that GitHub says were closed as completed today, in local
    /// time.
    pub issues_completed_today: u64,
    pub issues: Vec<ThemeIssueView>,
    /// The PM conversation turn the theme was recorded from, when the PM
    /// recorded it (Issue #7644).
    pub recorded_from: Option<ThemeSource>,
}

/// One human turn of the PM conversation on Home: the gwt Session of the PM
/// and the native id of the message in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeSource {
    pub session_id: String,
    pub message_id: String,
    /// RFC 3339.
    pub recorded_at: String,
}

/// A reference for retries of one publication. The conversation ids remain
/// in the PM's project-local record.
#[derive(Serialize, Deserialize)]
struct PublishedThemeSource {
    reference: String,
    recorded_at: String,
}

impl PublishedThemeSource {
    fn new(
        source: &ThemeSource,
        machine: &gwt_core::sharing::MachineId,
        destination: &str,
    ) -> Self {
        let reference = gwt_core::public_identity::marker(
            machine,
            &format!(
                "gwt published theme\n{destination}\n{}\n{}",
                source.session_id, source.message_id,
            ),
        );
        Self {
            reference,
            recorded_at: source.recorded_at.clone(),
        }
    }

    fn matches(&self, body: &str, legacy: &ThemeSource) -> bool {
        if let Some(publication) = theme_source_marker::<Self>(body) {
            return publication.reference == self.reference;
        }
        parse_theme_source(body).is_some_and(|old| {
            old.session_id == legacy.session_id && old.message_id == legacy.message_id
        })
    }
}

/// What the PM decided about one human turn (Issue #7644).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThemeDecision {
    /// Record a new theme.
    Create {
        title: String,
        summary: String,
        /// What the theme is done when, when it was said.
        done_when: Vec<String>,
    },
    /// Add what was asked or decided to an existing theme.
    Update { number: u64, note: String },
    /// Nothing was asked or decided (a question, small talk).
    None { reason: String },
    /// The user said not to make it a theme.
    Declined { reason: String },
}

const SOURCE_MARKER: &str = "<!-- gwt-theme-source ";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThemeIssueView {
    pub number: u64,
    pub title: String,
    /// `open` or `closed`.
    pub state: &'static str,
    pub url: String,
    /// Whether the Issue belongs to this project's repository, so it can be
    /// opened in the Issues screen.
    pub in_repository: bool,
}

/// Why a theme request was refused, as the screen shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeRefusal(pub String);

impl From<std::io::Error> for ThemeRefusal {
    fn from(error: std::io::Error) -> Self {
        Self(error.to_string())
    }
}

impl From<ApiError> for ThemeRefusal {
    fn from(error: ApiError) -> Self {
        Self(match error {
            ApiError::Unauthorized => {
                "GitHub sign-in is required. Sign in to GitHub, then try again.".to_string()
            }
            ApiError::PermissionDenied { message } => {
                format!("GitHub refused the request: {message}")
            }
            other => format!("GitHub could not be reached: {other}"),
        })
    }
}

/// Read the themes of the repository.
pub fn load_themes_view(
    client: &dyn IssueClient,
    now: UtcTimestamp,
) -> Result<ThemesView, ThemeRefusal> {
    Ok(themes_view(client.list_themes()?, now))
}

/// Restore the conversation link from this project's local theme decisions.
pub fn attach_local_theme_sources(view: &mut ThemesView, repo: &std::path::Path) -> std::io::Result<()> {
    let entries = view.themes.iter_mut().chain(&mut view.ended);
    let missing = entries
        .filter(|theme| theme.recorded_from.is_none())
        .collect::<Vec<_>>();
    let numbers = missing.iter().map(|theme| theme.number).collect();
    if missing.is_empty() {
        return Ok(());
    }
    let mut sources = crate::cli::hook::pm_reporting::local_theme_sources(repo, &numbers)?;
    for theme in missing {
        theme.recorded_from = sources.remove(&theme.number);
    }
    Ok(())
}

/// Delete one theme and answer with the themes that remain. The number must
/// name a current theme: this request never touches any other Issue.
///
/// A theme is deleted by closing its GitHub Issue as not planned. Nothing is
/// erased: the Issue and the issues under it stay on GitHub, and reopening the
/// Issue there brings the theme back.
pub fn delete_theme(
    client: &dyn IssueClient,
    cache: &Cache,
    number: u64,
    now: UtcTimestamp,
) -> Result<ThemesView, ThemeRefusal> {
    let mut listing = client.list_themes()?;
    if !listing.themes.iter().any(|theme| theme.number.0 == number) {
        return Err(ThemeRefusal(format!(
            "Issue #{number} is not a theme of this project, so it was not closed."
        )));
    }
    settle_issue(client, IssueNumber(number), IssueSettlement::NotPlanned).map_err(|error| {
            ThemeRefusal(match error {
                ApiError::PermissionDenied { .. } => format!(
                    "GitHub did not close Issue #{number}. Closing an Issue needs write access to the repository."
                ),
                other => ThemeRefusal::from(other).0,
            })
        })?;
    // Drop the cached copy instead of rewriting it as closed: a theme given up
    // is not work completed today, and the next refresh reads it back closed.
    let _ = cache.remove_issue(IssueNumber(number));
    listing.themes.retain(|theme| theme.number.0 != number);
    Ok(themes_view(listing, now))
}

fn themes_view(listing: ThemeListing, now: UtcTimestamp) -> ThemesView {
    ThemesView {
        themes: listing
            .themes
            .into_iter()
            .map(|theme| theme_view(theme, false, now))
            .collect(),
        ended: listing
            .ended
            .into_iter()
            .map(|theme| theme_view(theme, true, now))
            .filter(|theme| theme.state.is_some())
            .collect(),
        completed_today: None,
        truncated: listing.truncated,
    }
}

fn theme_view(theme: ThemeIssue, closed: bool, now: UtcTimestamp) -> ThemeView {
    let words = theme_words(&theme.body);
    ThemeView {
        purpose: words.purpose,
        done_when: words.done_when,
        state: theme_state(&theme.body, closed),
        recorded_from: parse_theme_source(&theme.body),
        number: theme.number.0,
        summary: theme_summary(&theme.body),
        title: theme.title,
        url: theme.url,
        issues_total: theme.sub_issues_total,
        issues_completed: theme.sub_issues_completed,
        issues_completed_today: theme
            .sub_issues
            .iter()
            .filter(|issue| issue.state == IssueState::Closed && !issue.cancelled)
            .filter(|issue| {
                issue
                    .closed_at
                    .is_some_and(|at| at.local_datetime().date() == now.local_datetime().date())
            })
            .count() as u64,
        issues: theme
            .sub_issues
            .into_iter()
            .map(|issue| ThemeIssueView {
                number: issue.number.0,
                title: issue.title,
                state: match issue.state {
                    IssueState::Open => "open",
                    IssueState::Closed => "closed",
                },
                url: issue.url,
                in_repository: issue.in_repository,
            })
            .collect(),
    }
}

/// Carry out the PM's decision on GitHub: create the theme Issue or comment on
/// an existing theme. Answers with the theme's number; `None` and `Declined`
/// write nothing to GitHub.
pub fn record_theme(
    client: &dyn IssueClient,
    decision: &ThemeDecision,
    source: &ThemeSource,
    machine: Option<&gwt_core::sharing::MachineId>,
    project: &str,
) -> Result<Option<u64>, ThemeRefusal> {
    let publication = |destination: &str| {
        machine
            .map(|machine| {
                PublishedThemeSource::new(source, machine, &format!("{project}\n{destination}"))
            })
            .ok_or_else(|| ThemeRefusal("The local theme publication identity is unavailable.".into()))
    };
    match decision {
        ThemeDecision::Create {
            title,
            summary,
            done_when,
        } => {
            let done_when = checked_done_when(done_when)?;
            let title = crate::process::public_text(title.trim())?;
            let publication = publication(&format!("create:{title}"))?;
            // A create whose reply was lost, or whose local record failed, is
            // run again: the theme it left behind is the answer.
            let recorded = client.list_recent_open_issues()?.into_iter().find(|issue| {
                issue.title.trim() == title
                    && issue.labels.iter().any(|label| label == THEME_LABEL)
                    && publication.matches(&issue.body, source)
            });
            if let Some(theme) = recorded {
                return Ok(Some(theme.number.0));
            }
            let issue = client.create_issue(
                &title,
                &crate::process::public_text(&recorded_theme_body(summary, &done_when, &publication))?,
                &[THEME_LABEL.to_string()],
            )?;
            Ok(Some(issue.number.0))
        }
        ThemeDecision::Update { number, note } => {
            let fetched = client.fetch(IssueNumber(*number), None);
            // The label says it. Only an Issue that is a theme by the Issues
            // under it needs the whole list, which costs GitHub a lot.
            let is_labelled = matches!(&fetched, Ok(gwt_github::FetchResult::Updated(issue))
                if issue.state == gwt_github::IssueState::Open
                    && issue.labels.iter().any(|label| label == THEME_LABEL));
            if !is_labelled
                && !client
                    .list_themes()?
                    .themes
                    .iter()
                    .any(|theme| theme.number.0 == *number)
            {
                return Err(ThemeRefusal(format!(
                    "Issue #{number} is not a theme of this project, so nothing was recorded on it."
                )));
            }
            let publication = publication(&format!("update:{number}"))?;
            let gwt_github::FetchResult::Updated(theme) = fetched? else {
                return Err(ThemeRefusal(
                    "The theme could not be read before adding its note.".into(),
                ));
            };
            if !theme
                .comments
                .iter()
                .any(|comment| publication.matches(&comment.body, source))
            {
                let note = crate::process::public_text(&recorded_note(note, &publication))?;
                client.create_comment(IssueNumber(*number), &note)?;
            }
            Ok(Some(*number))
        }
        ThemeDecision::None { .. } | ThemeDecision::Declined { .. } => Ok(None),
    }
}

/// The body of a theme recorded from the conversation: the summary first, so
/// the screen's description is the summary, then where it came from, then what
/// the theme is done when.
fn recorded_theme_body(summary: &str, done_when: &[String], source: &PublishedThemeSource) -> String {
    let mut body = recorded_note(summary, source);
    let section = ending::done_when_section(done_when);
    if !section.is_empty() {
        body.push('\n');
        body.push_str(&section);
    }
    body
}

fn recorded_note(text: &str, source: &PublishedThemeSource) -> String {
    let marker = serde_json::to_string(source).unwrap_or_default();
    format!(
        "{}\n\nRecorded automatically from the PM conversation on Home ({}).\n\n{SOURCE_MARKER}{} -->\n",
        text.trim(),
        source.recorded_at,
        // Keep the marker one HTML comment whatever the ids hold.
        marker.replace("--", "\\u002d\\u002d"),
    )
}

/// The conversation turn named in a theme body or comment, if any.
pub fn parse_theme_source(body: &str) -> Option<ThemeSource> {
    theme_source_marker(body)
}

fn theme_source_marker<T: serde::de::DeserializeOwned>(body: &str) -> Option<T> {
    let (_, rest) = body.split_once(SOURCE_MARKER)?;
    let (json, _) = rest.split_once("-->")?;
    serde_json::from_str(json.trim()).ok()
}

/// The first paragraph of an Issue body that says something: comments,
/// headings and blank lines are skipped, and a long paragraph is cut short.
pub fn theme_summary(body: &str) -> String {
    let mut text = theme_words(body).purpose.replace('\n', " ");
    if text.chars().count() > SUMMARY_MAX_CHARS {
        text = text.chars().take(SUMMARY_MAX_CHARS).collect::<String>() + "…";
    }
    text
}

#[cfg(test)]
mod tests {
    use gwt_github::{client::ThemeSubIssue, FakeIssueClient, IssueSnapshot, UpdatedAt};
    use time::Duration;

    use super::*;

    fn snapshot(number: u64, state: IssueState) -> IssueSnapshot {
        IssueSnapshot {
            number: IssueNumber(number),
            author_login: None,
            title: format!("Issue {number}"),
            body: String::new(),
            labels: Vec::new(),
            state,
            updated_at: UpdatedAt::new("t"),
            comments: Vec::new(),
        }
    }

    fn theme(number: u64, sub_issues: &[(u64, IssueState)]) -> ThemeIssue {
        ThemeIssue {
            number: IssueNumber(number),
            title: format!("Theme {number}"),
            body: "<!-- marker -->\n## Goal\n\nRebuild every screen.\nIn one pass.\n\nLater text."
                .to_string(),
            url: format!("https://github.com/o/r/issues/{number}"),
            sub_issues_total: sub_issues.len() as u64,
            sub_issues_completed: sub_issues
                .iter()
                .filter(|(_, state)| *state == IssueState::Closed)
                .count() as u64,
            sub_issues: sub_issues
                .iter()
                .map(|(number, state)| ThemeSubIssue {
                    number: IssueNumber(*number),
                    title: format!("Issue {number}"),
                    state: *state,
                    cancelled: false,
                    closed_at: None,
                    url: format!("https://github.com/o/r/issues/{number}"),
                    in_repository: true,
                })
                .collect(),
        }
    }

    #[test]
    fn summary_is_the_first_paragraph_without_markup_lines() {
        assert_eq!(
            theme_summary("<!-- a\nb -->\n# Title\n\nFirst line.\nSecond line.\n\nNext."),
            "First line. Second line."
        );
        assert_eq!(theme_summary("Lead <!-- note --> text\n\nNext."), "Lead");
        assert_eq!(theme_summary("\n\n"), "");
        let long = "x".repeat(400);
        let summary = theme_summary(&long);
        assert_eq!(summary.chars().count(), SUMMARY_MAX_CHARS + 1);
        assert!(summary.ends_with('…'));
    }

    #[test]
    fn view_carries_github_totals() {
        let client = FakeIssueClient::new();
        let now = UtcTimestamp::now();
        let mut listed = theme(
            7,
            &[
                (8, IssueState::Open),
                (9, IssueState::Closed),
                (11, IssueState::Closed),
                (12, IssueState::Closed),
            ],
        );
        for (index, days, cancelled) in [(1, 0, false), (2, -3, false), (3, 0, true)] {
            listed.sub_issues[index].closed_at = now.checked_add(Duration::days(days));
            listed.sub_issues[index].cancelled = cancelled;
        }
        client.seed_themes(vec![listed]);

        let view = load_themes_view(&client, now).unwrap();

        assert!(!view.truncated);
        let theme = &view.themes[0];
        assert_eq!(theme.number, 7);
        assert_eq!(theme.summary, "Rebuild every screen. In one pass.");
        assert_eq!((theme.issues_total, theme.issues_completed), (4, 3));
        assert_eq!(
            theme.issues_completed_today, 1,
            "#11 was closed on another day, #12 was given up"
        );
        assert_eq!(theme.issues[0].state, "open");
        assert_eq!(theme.issues[1].state, "closed");
        assert!(theme.issues[1].in_repository);
    }

    #[test]
    fn deleting_a_theme_closes_its_issue_as_not_planned_and_drops_it_from_the_view() {
        let temp = tempfile::tempdir().unwrap();
        let cache = Cache::new(temp.path().to_path_buf());
        cache
            .write_snapshot(&snapshot(7, IssueState::Open))
            .unwrap();
        let client = FakeIssueClient::new();
        client.seed(snapshot(7, IssueState::Open));
        client.seed_themes(vec![
            theme(7, &[(8, IssueState::Open)]),
            theme(20, &[(21, IssueState::Open)]),
        ]);

        let view = delete_theme(&client, &cache, 7, UtcTimestamp::now()).unwrap();

        assert_eq!(
            view.themes
                .iter()
                .map(|theme| theme.number)
                .collect::<Vec<_>>(),
            vec![20]
        );
        assert!(client
            .call_log()
            .contains(&"set_state:#7:not_planned".to_string()));
        // A theme given up is not an Issue completed today.
        assert!(cache.load_entry(IssueNumber(7)).is_none());
    }

    #[test]
    fn only_a_theme_can_be_deleted() {
        let temp = tempfile::tempdir().unwrap();
        let cache = Cache::new(temp.path().to_path_buf());
        let client = FakeIssueClient::new();
        client.seed(snapshot(8, IssueState::Open));
        client.seed_themes(vec![theme(7, &[(8, IssueState::Open)])]);

        let refusal = delete_theme(&client, &cache, 8, UtcTimestamp::now()).unwrap_err();

        assert!(refusal.0.contains("#8"));
        assert!(!client
            .call_log()
            .iter()
            .any(|call| call.starts_with("set_state")));
    }

    #[test]
    fn a_failed_close_is_refused_with_the_reason() {
        let temp = tempfile::tempdir().unwrap();
        let cache = Cache::new(temp.path().to_path_buf());
        let client = FakeIssueClient::new();
        // The Issue is unknown to the client, so the close itself fails.
        client.seed_themes(vec![theme(7, &[(8, IssueState::Open)])]);

        let refusal = delete_theme(&client, &cache, 7, UtcTimestamp::now()).unwrap_err();

        assert!(refusal.0.contains("could not be reached"), "{}", refusal.0);
    }

    fn source() -> ThemeSource {
        ThemeSource {
            session_id: "pm-session".into(),
            message_id: "native-turn".into(),
            recorded_at: "2026-11-23T10:00:00Z".into(),
        }
    }

    fn fixture_machine() -> gwt_core::sharing::MachineId {
        "fixture-installation".to_string().try_into().unwrap()
    }

    #[test]
    fn a_created_theme_is_a_labelled_issue_that_names_its_conversation() {
        let client = FakeIssueClient::new();

        let recorded = record_theme(
            &client,
            &ThemeDecision::Create {
                title: "Rebuild the GUI".into(),
                summary: "Make Home the place to talk to the PM.".into(),
                done_when: vec!["- The PM answers on Home".into(), " ".into()],
            },
            &source(),
            Some(&fixture_machine()),
            "fixture-project",
        )
        .unwrap()
        .expect("a created theme has a number");

        let gwt_github::FetchResult::Updated(issue) =
            client.fetch(IssueNumber(recorded), None).unwrap()
        else {
            panic!("the created theme is readable");
        };
        assert_eq!(issue.title, "Rebuild the GUI");
        assert_eq!(
            issue.labels,
            vec![gwt_github::client::THEME_LABEL.to_string()]
        );
        assert_eq!(
            theme_summary(&issue.body),
            "Make Home the place to talk to the PM."
        );
        assert!(parse_theme_source(&issue.body).is_none());
        assert!(!issue.body.contains("pm-session"));
        assert!(!issue.body.contains("native-turn"));
        assert!(issue.body.contains("PM conversation"));
        assert_eq!(
            theme_words(&issue.body).done_when,
            ["The PM answers on Home"]
        );
    }

    #[test]
    fn a_theme_whose_create_reply_was_lost_is_not_created_twice() {
        let client = FakeIssueClient::new();
        let create = |title: &str| ThemeDecision::Create {
            title: title.into(),
            summary: "Make Home the place to talk to the PM.".into(),
            done_when: Vec::new(),
        };
        client.fail_next_create_issue_reply(ApiError::Network("reset".into()));
        assert!(record_theme(&client, &create("Rebuild /Users/example-fixture/work/gui"), &source(), Some(&fixture_machine()), "fixture-project").is_err());

        let again = record_theme(&client, &create("Rebuild /Users/example-fixture/work/gui"), &source(), Some(&fixture_machine()), "fixture-project").unwrap();

        let themes = client.list_themes().unwrap().themes;
        assert_eq!(themes.len(), 1);
        assert_eq!(themes[0].title, "Rebuild ~/work/gui");
        assert_eq!(again, Some(1));
        // Another theme of the same message is no repeat.
        assert_eq!(
            record_theme(&client, &create("Search"), &source(), Some(&fixture_machine()), "fixture-project").unwrap(),
            Some(2)
        );
    }

    #[test]
    fn an_update_comments_on_a_theme_and_refuses_any_other_issue() {
        let client = FakeIssueClient::new();
        client.seed(snapshot(7, IssueState::Open));
        client.seed(snapshot(8, IssueState::Open));
        client.seed_themes(vec![theme(7, &[(8, IssueState::Open)])]);
        let update = |number| ThemeDecision::Update {
            number,
            note: "Decided: the PM view is removed.".into(),
        };

        assert_eq!(
            record_theme(&client, &update(7), &source(), Some(&fixture_machine()), "fixture-project").unwrap(),
            Some(7)
        );
        let comments = client.comments(IssueNumber(7));
        assert_eq!(comments.len(), 1);
        assert!(comments[0]
            .body
            .starts_with("Decided: the PM view is removed."));
        assert!(parse_theme_source(&comments[0].body).is_none());
        assert!(!comments[0].body.contains("pm-session"));
        assert!(!comments[0].body.contains("native-turn"));
        assert_eq!(record_theme(&client, &update(7), &source(), Some(&fixture_machine()), "fixture-project").unwrap(), Some(7));
        assert_eq!(client.comments(IssueNumber(7)).len(), 1);

        let refusal = record_theme(&client, &update(8), &source(), Some(&fixture_machine()), "fixture-project").unwrap_err();
        assert!(refusal.0.contains("#8"), "{}", refusal.0);
        assert!(client.comments(IssueNumber(8)).is_empty());
    }

    /// Reading every open Issue to know one theme is what a message of the
    /// user cost GitHub the most.
    #[test]
    fn a_labelled_theme_is_known_without_the_list_of_themes() {
        let client = FakeIssueClient::new();
        let mut theme = snapshot(7, IssueState::Open);
        theme.labels = vec![THEME_LABEL.to_string()];
        client.seed(theme);
        let mut closed = snapshot(9, IssueState::Closed);
        closed.labels = vec![THEME_LABEL.to_string()];
        client.seed(closed);
        let update = |number| ThemeDecision::Update {
            number,
            note: "Also by date.".into(),
        };
        let record = |number| {
            record_theme(&client, &update(number), &source(), Some(&fixture_machine()), "fixture-project")
        };
        assert_eq!(record(7).unwrap(), Some(7));
        assert!(!client.call_log().iter().any(|call| call.starts_with("list_themes")));
        assert!(record(9).is_err(), "a finished theme takes nothing");
        assert!(client.comments(IssueNumber(9)).is_empty());
    }

    #[test]
    fn no_theme_and_a_declined_theme_touch_nothing_on_github() {
        let client = FakeIssueClient::new();
        for decision in [
            ThemeDecision::None {
                reason: "A status question.".into(),
            },
            ThemeDecision::Declined {
                reason: "The user said not to make this a theme.".into(),
            },
        ] {
            assert_eq!(record_theme(&client, &decision, &source(), Some(&fixture_machine()), "fixture-project").unwrap(), None);
        }
        assert!(client.call_log().is_empty());
    }

    #[test]
    fn the_view_says_which_conversation_recorded_a_theme() {
        let mut recorded = theme(7, &[]);
        recorded.body = format!(
            "Make Home the place to talk.\n\n{SOURCE_MARKER}{} -->\n",
            serde_json::to_string(&source()).unwrap(),
        );
        let client = FakeIssueClient::new();
        client.seed_themes(vec![recorded, theme(9, &[(8, IssueState::Open)])]);

        let view = load_themes_view(&client, UtcTimestamp::now()).unwrap();

        assert_eq!(view.themes[0].recorded_from, Some(source()));
        assert_eq!(view.themes[0].summary, "Make Home the place to talk.");
        assert_eq!(view.themes[1].recorded_from, None);
        // A marker that cannot be read is no source, not an error.
        assert_eq!(
            parse_theme_source("<!-- gwt-theme-source {broken -->"),
            None
        );
    }

    #[test]
    fn refusals_say_what_to_do() {
        assert!(ThemeRefusal::from(ApiError::Unauthorized)
            .0
            .contains("Sign in"));
        assert!(ThemeRefusal::from(ApiError::PermissionDenied {
            message: "no".into()
        })
        .0
        .contains("no"));
        assert!(ThemeRefusal::from(ApiError::Network("down".into()))
            .0
            .contains("down"));
        // No themes is an answer, not a refusal.
        let client = FakeIssueClient::new();
        assert!(load_themes_view(&client, UtcTimestamp::now())
            .unwrap()
            .themes
            .is_empty());
    }
}
