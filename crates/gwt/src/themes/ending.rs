//! How a theme ends (SPEC gui/theme-management FR-019 to FR-024): what it is
//! done when, stopping and starting it again, and finishing it.
//!
//! GitHub holds all of it. What a theme is done when is a list in the Issue
//! body that anyone can read there. Why a theme is closed is a hidden marker in
//! the same body, because GitHub's own "not planned" cannot tell a theme that
//! was stopped from one that was deleted.

use std::path::Path;

use gwt_core::timestamp::UtcTimestamp;
use gwt_github::{
    body::is_spec_body,
    client::{FetchResult, IssueFieldsPatch, ThemeIssue, THEME_LABEL},
    ApiError, Cache, IssueClient, IssueNumber, IssueState,
};
use serde::{Deserialize, Serialize};

use super::{themes_view, ThemeRefusal, ThemesView};
use crate::{
    scheduler::{person_order, AgentAssignmentDecider},
    scheduler_settlement::{certify_theme, settle_issue, IssueSettlement},
};

const STATE_MARKER: &str = "<!-- gwt-theme-state ";
const DONE_WHEN_HEADING: &str = "## Done when";
/// The headings that open the list, lower-cased. A person may have written the
/// Issue by hand.
const DONE_WHEN_HEADINGS: &[&str] = &["done when", "終わりの条件", "完了の条件", "完了条件"];

const MAX_CONDITIONS: usize = 20;
const MAX_CONDITION_CHARS: usize = 300;
const MAX_PURPOSE_CHARS: usize = 2_000;
const MAX_NOTE_CHARS: usize = 1_000;

/// One condition the PM found met, and what shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetCondition {
    pub condition: String,
    pub evidence: String,
}

/// What gwt last did to the theme, kept in the Issue body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ThemeState {
    /// Closed for now. `queued` are the Issues that left the queue with it, in
    /// their order, so that starting again puts them back.
    Stopped {
        at: String,
        #[serde(default)]
        queued: Vec<u64>,
    },
    /// The PM found every condition met.
    Done {
        at: String,
        #[serde(default)]
        met: Vec<MetCondition>,
    },
    /// The person said that it was not finished after all.
    Reopened { at: String, why: String },
}

impl ThemeState {
    /// Whether the marker explains a theme that is closed (or open). A marker
    /// that contradicts GitHub is left over from a change made there.
    fn explains(&self, closed: bool) -> bool {
        matches!(self, Self::Reopened { .. }) != closed
    }
}

/// The theme's own words, as the edit form shows them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeWords {
    pub purpose: String,
    pub done_when: Vec<String>,
}

/// What a person or the PM changes about a theme.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum ThemeChange {
    /// `previous` is what was shown, so words changed elsewhere meanwhile are
    /// not overwritten.
    Describe {
        words: ThemeWords,
        previous: ThemeWords,
    },
    Stop,
    Restart,
    /// The theme was finished too early; `why` says what is missing.
    Unfinished {
        why: String,
    },
}

/// Which lines of a body hold what, as half-open ranges of line numbers.
struct Parts {
    purpose: std::ops::Range<usize>,
    done_when: std::ops::Range<usize>,
    conditions: Vec<String>,
}

/// The text of one list item, without its bullet and checkbox.
fn list_item(line: &str) -> Option<&str> {
    let line = line.trim_start();
    let text = ["- ", "* ", "+ "]
        .iter()
        .find_map(|bullet| line.strip_prefix(bullet))
        .or_else(|| {
            let digits = line.bytes().take_while(u8::is_ascii_digit).count();
            (digits > 0)
                .then(|| line[digits..].strip_prefix(". "))
                .flatten()
        })?;
    let text = text.trim();
    Some(
        ["[ ]", "[x]", "[X]"]
            .iter()
            .find_map(|mark| text.strip_prefix(mark))
            .unwrap_or(text)
            .trim(),
    )
}

fn opens_done_when(line: &str) -> bool {
    let text = line.trim().trim_start_matches('#');
    text.len() != line.trim().len()
        && DONE_WHEN_HEADINGS.contains(
            &text
                .trim()
                .trim_end_matches([':', '：'])
                .to_lowercase()
                .as_str(),
        )
}

fn parts(lines: &[&str]) -> Parts {
    let start = lines
        .iter()
        .position(|line| opens_done_when(line))
        .unwrap_or(lines.len());
    let mut end = (start + 1).min(lines.len());
    let mut conditions: Vec<String> = Vec::new();
    for (index, line) in lines.iter().enumerate().skip(start + 1) {
        if line.trim().is_empty() {
            continue;
        }
        if let Some(text) = list_item(line) {
            conditions.push(text.to_string());
        } else if index == end && line.starts_with([' ', '\t']) && !conditions.is_empty() {
            // An item that goes on in the next line.
            let last = conditions.last_mut().expect("one condition at least");
            last.push(' ');
            last.push_str(line.trim());
        } else {
            break;
        }
        end = index + 1;
    }
    conditions.retain(|condition| !condition.is_empty());

    // The purpose is the first paragraph that is neither a comment, a heading
    // nor the list above.
    let mut purpose = lines.len()..lines.len();
    let mut in_comment = false;
    for (index, line) in lines.iter().enumerate() {
        let mut text = line.trim();
        if in_comment {
            let Some((_, rest)) = text.split_once("-->") else {
                continue;
            };
            in_comment = false;
            text = rest.trim();
        }
        if let Some((before, rest)) = text.split_once("<!--") {
            in_comment = !rest.contains("-->");
            text = before.trim();
        }
        let speaks = !text.is_empty() && !text.starts_with('#') && !(start..end).contains(&index);
        match (speaks, purpose.is_empty()) {
            (true, true) => purpose = index..index + 1,
            (true, false) => purpose.end = index + 1,
            (false, true) => {}
            (false, false) => break,
        }
    }
    Parts {
        purpose,
        done_when: start..end,
        conditions,
    }
}

/// What the theme is for and what it is done when, as its body has them.
pub fn theme_words(body: &str) -> ThemeWords {
    let lines: Vec<&str> = body.lines().collect();
    let parts = parts(&lines);
    ThemeWords {
        purpose: lines[parts.purpose]
            .iter()
            .map(|line| line.split("<!--").next().unwrap_or_default().trim())
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        done_when: parts.conditions,
    }
}

/// The list of conditions as the body holds it, or nothing without conditions.
pub(super) fn done_when_section(done_when: &[String]) -> String {
    if done_when.is_empty() {
        return String::new();
    }
    let items: Vec<String> = done_when.iter().map(|text| format!("- {text}")).collect();
    format!("{DONE_WHEN_HEADING}\n\n{}\n", items.join("\n"))
}

/// The body with other words. Everything else in it stays as it is.
fn body_with_words(body: &str, words: &ThemeWords) -> Result<String, ThemeRefusal> {
    let mut lines: Vec<String> = body.lines().map(str::to_string).collect();
    let refs: Vec<&str> = body.lines().collect();
    let found = parts(&refs);
    if refs[found.purpose.clone()]
        .iter()
        .any(|line| line.contains("<!--") || line.contains("-->"))
        && theme_words(body).purpose != words.purpose
    {
        return Err(ThemeRefusal(
            "This theme's description holds hidden notes, so it cannot be changed here. Change it on GitHub."
                .to_string(),
        ));
    }
    let to_lines = |text: &str| text.lines().map(str::to_string).collect::<Vec<_>>();
    let section = to_lines(&done_when_section(&words.done_when));
    let mut purpose = to_lines(&words.purpose);
    let mut edits = Vec::new();
    if found.done_when.is_empty() {
        if !section.is_empty() {
            if refs.last().is_some_and(|line| !line.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.extend(section);
        }
    } else {
        edits.push((found.done_when, section));
    }
    if found.purpose.is_empty() {
        purpose.push(String::new());
        edits.push((0..0, purpose));
    } else if theme_words(body).purpose != words.purpose {
        edits.push((found.purpose, purpose));
    }
    // From the end, so the ranges before an edit keep their line numbers.
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    for (range, text) in edits {
        lines.splice(range, text);
    }
    Ok(lines.join("\n").trim_end().to_string() + "\n")
}

/// What the body's marker says, when it agrees with whether GitHub has the
/// theme closed.
pub fn theme_state(body: &str, closed: bool) -> Option<ThemeState> {
    let (_, rest) = body.rsplit_once(STATE_MARKER)?;
    let (json, _) = rest.split_once("-->")?;
    serde_json::from_str::<ThemeState>(json.trim())
        .ok()
        .filter(|state| state.explains(closed))
}

fn body_with_state(body: &str, state: Option<&ThemeState>) -> String {
    let kept: Vec<&str> = body
        .lines()
        .filter(|line| !line.trim_start().starts_with(STATE_MARKER))
        .collect();
    let mut body = kept.join("\n").trim_end().to_string();
    if let Some(state) = state {
        // Keep the marker one HTML comment whatever the words hold.
        let json = serde_json::to_string(state)
            .unwrap_or_default()
            .replace("--", "\\u002d\\u002d")
            .replace('>', "\\u003e");
        if !body.is_empty() {
            body.push_str("\n\n");
        }
        body.push_str(&format!("{STATE_MARKER}{json} -->"));
    }
    body + "\n"
}

/// One line of plain text, or why it cannot be taken.
fn one_line(text: &str, limit: usize, what: &str) -> Result<String, ThemeRefusal> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return Err(ThemeRefusal(format!("Write {what} first.")));
    }
    if text.chars().count() > limit {
        return Err(ThemeRefusal(format!(
            "Write {what} in {limit} characters or fewer."
        )));
    }
    if text.contains("<!--") || text.contains("-->") {
        return Err(ThemeRefusal(format!(
            "Write {what} without <!-- or -->, which GitHub hides."
        )));
    }
    Ok(text)
}

/// The conditions as they are written into the body: one line each, none
/// twice. An empty list is a decision too, and blank rows are left out.
pub fn checked_done_when(done_when: &[String]) -> Result<Vec<String>, ThemeRefusal> {
    let mut checked: Vec<String> = Vec::new();
    for text in done_when.iter().filter(|text| !text.trim().is_empty()) {
        let text = one_line(text, MAX_CONDITION_CHARS, "each condition")?;
        // A bullet or a checkbox typed with it would be read back without it.
        let text = list_item(&text).map(str::to_string).unwrap_or(text);
        if !text.is_empty() && !checked.contains(&text) {
            checked.push(text);
        }
    }
    if checked.len() > MAX_CONDITIONS {
        return Err(ThemeRefusal(format!(
            "A theme takes {MAX_CONDITIONS} conditions at most."
        )));
    }
    Ok(checked)
}

fn checked_words(words: &ThemeWords) -> Result<ThemeWords, ThemeRefusal> {
    // One paragraph: a blank line would leave the rest behind on the next edit.
    let lines: Vec<&str> = words
        .purpose
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.iter().any(|line| line.starts_with('#')) {
        return Err(ThemeRefusal(
            "Write what the theme is for without headings.".to_string(),
        ));
    }
    one_line(&words.purpose, MAX_PURPOSE_CHARS, "what the theme is for")?;
    Ok(ThemeWords {
        purpose: lines.join("\n"),
        done_when: checked_done_when(&words.done_when)?,
    })
}

struct Found {
    theme: ThemeIssue,
    labels: Vec<String>,
    closed: bool,
}

/// The theme as GitHub has it now: a current one, or one that gwt ended.
fn find(client: &dyn IssueClient, number: u64) -> Result<Found, ThemeRefusal> {
    let listing = client.list_themes()?;
    let named = |theme: &ThemeIssue| theme.number.0 == number;
    let (theme, closed) = match listing.themes.into_iter().find(named) {
        Some(theme) => (theme, false),
        None => listing
            .ended
            .into_iter()
            .find(named)
            .map(|theme| (theme, true))
            .ok_or_else(|| {
                ThemeRefusal(format!(
                    "Issue #{number} is not a theme of this project, so nothing was changed."
                ))
            })?,
    };
    if is_spec_body(&theme.body) {
        return Err(ThemeRefusal(format!(
            "#{number} is a specification, which gwt keeps in sections, so nothing was changed."
        )));
    }
    let labels = match client.fetch(IssueNumber(number), None)? {
        FetchResult::Updated(issue) => issue.labels,
        FetchResult::NotModified => {
            return Err(ThemeRefusal(format!(
                "GitHub did not answer with Issue #{number}. Try again."
            )))
        }
    };
    Ok(Found {
        theme,
        labels,
        closed,
    })
}

fn write_body(client: &dyn IssueClient, found: &Found, body: String) -> Result<(), ThemeRefusal> {
    let body = crate::process::public_text(&body)?;
    // A theme known only by the Issues under it takes the label, or it could
    // not be found again once it is closed.
    let mut labels = found.labels.clone();
    let labelled = labels.iter().any(|label| label == THEME_LABEL);
    if !labelled {
        labels.push(THEME_LABEL.to_string());
    }
    client
        .patch_issue_fields(
            found.theme.number,
            &IssueFieldsPatch {
                title: None,
                body: Some(body),
                labels: (!labelled).then_some(labels),
            },
        )
        .map(|_| ())
        .map_err(|error| write_refused(found.theme.number.0, error))
}

fn write_refused(number: u64, error: ApiError) -> ThemeRefusal {
    match error {
        ApiError::PermissionDenied { .. } => ThemeRefusal(format!(
            "GitHub did not change Issue #{number}. Changing an Issue needs write access to the repository."
        )),
        other => other.into(),
    }
}

fn settle(
    client: &dyn IssueClient,
    cache: &Cache,
    number: IssueNumber,
    settlement: IssueSettlement,
) -> Result<(), ThemeRefusal> {
    settle_issue(client, number, settlement).map_err(|error| write_refused(number.0, error))?;
    // As for a deleted theme: a theme is no task that was completed today.
    let _ = cache.remove_issue(number);
    Ok(())
}

/// Change one theme and answer with the themes as they are then.
pub fn change_theme(
    client: &dyn IssueClient,
    cache: &Cache,
    project_root: &Path,
    number: u64,
    change: &ThemeChange,
    decided_by: AgentAssignmentDecider,
) -> Result<ThemesView, ThemeRefusal> {
    let now = UtcTimestamp::now();
    match change {
        ThemeChange::Describe { words, previous } => {
            describe(client, number, |current| {
                if current != previous {
                    return Err(ThemeRefusal(
                        "The theme was changed meanwhile. Your text is still here: copy it, cancel, and make your change in the newer one."
                            .to_string(),
                    ));
                }
                Ok(words.clone())
            })?;
        }
        ThemeChange::Stop => {
            stop(
                client,
                cache,
                project_root,
                number,
                decided_by,
                &now.to_rfc3339(),
            )?;
        }
        ThemeChange::Restart => {
            restart(
                client,
                cache,
                project_root,
                number,
                decided_by,
                &now.to_rfc3339(),
            )?;
        }
        ThemeChange::Unfinished { why } => {
            unfinished(client, cache, number, why, &now.to_rfc3339())?;
        }
    }
    client.accept_fewer_themes();
    Ok(themes_view(client.list_themes()?, now))
}

/// Write what the theme is for and what it is done when. `words` answers with
/// the new ones from those GitHub has now.
pub fn describe(
    client: &dyn IssueClient,
    number: u64,
    words: impl FnOnce(&ThemeWords) -> Result<ThemeWords, ThemeRefusal>,
) -> Result<ThemeWords, ThemeRefusal> {
    let found = find(client, number)?;
    let current = theme_words(&found.theme.body);
    let words = checked_words(&words(&current)?)?;
    if current != words {
        write_body(client, &found, body_with_words(&found.theme.body, &words)?)?;
    }
    Ok(words)
}

/// Open a finished theme again, because something is missing after all.
pub fn unfinished(
    client: &dyn IssueClient,
    cache: &Cache,
    number: u64,
    why: &str,
    now: &str,
) -> Result<(), ThemeRefusal> {
    let why = one_line(why, MAX_NOTE_CHARS, "what is still missing")?;
    let found = find(client, number)?;
    if !matches!(
        theme_state(&found.theme.body, found.closed),
        Some(ThemeState::Done { .. })
    ) {
        return Err(ThemeRefusal(format!("Theme #{number} is not finished.")));
    }
    settle(client, cache, found.theme.number, IssueSettlement::Reopened)?;
    let state = ThemeState::Reopened {
        at: now.to_string(),
        why,
    };
    write_body(
        client,
        &found,
        body_with_state(&found.theme.body, Some(&state)),
    )
}

/// Finish a theme: every condition has its evidence, and no task under it is
/// open. The PM decides it; the person can say that it is not finished yet.
pub fn finish_theme(
    client: &dyn IssueClient,
    cache: &Cache,
    number: u64,
    met: &[MetCondition],
) -> Result<(), ThemeRefusal> {
    let found = find(client, number)?;
    if found.closed {
        return Err(ThemeRefusal(format!("Theme #{number} is already closed.")));
    }
    let met: Vec<MetCondition> = met
        .iter()
        .map(|met| {
            Ok(MetCondition {
                condition: one_line(&met.condition, MAX_CONDITION_CHARS, "each condition")?,
                evidence: one_line(&met.evidence, MAX_NOTE_CHARS, "the evidence")?,
            })
        })
        .collect::<Result<_, ThemeRefusal>>()?;
    let conditions = theme_words(&found.theme.body).done_when;
    let certified = certify_theme(&found.theme, &conditions, &met).map_err(ThemeRefusal)?;
    let state = ThemeState::Done {
        at: UtcTimestamp::now().to_rfc3339(),
        met,
    };
    write_body(
        client,
        &found,
        body_with_state(&found.theme.body, Some(&state)),
    )?;
    settle(
        client,
        cache,
        found.theme.number,
        IssueSettlement::Completed(certified),
    )
}

/// Close the theme for now, and take its waiting tasks out of this computer's
/// queue. Tasks that are running go on; the PM brings them to an end. Answers
/// with the Issues that left the queue. Where a person put one of them in its
/// place, nothing is changed before they agree to it (pm-agent FR-016).
pub fn stop(
    client: &dyn IssueClient,
    cache: &Cache,
    project_root: &Path,
    number: u64,
    decided_by: AgentAssignmentDecider,
    now: &str,
) -> Result<Vec<u64>, ThemeRefusal> {
    let found = find(client, number)?;
    let under = open_issues(&found.theme);
    let waiting = queued(project_root, &under).map_err(|error| {
        ThemeRefusal(format!(
            "The queue could not be read, so nothing was changed: {error}"
        ))
    })?;
    if decided_by != AgentAssignmentDecider::User {
        let why = format!("It stops theme #{number}, {}.", found.theme.title);
        let question = person_order::ask_before_leaving(project_root, &waiting, &why)
            .map_err(|error| ThemeRefusal(format!("Nothing was changed: {error}")))?;
        if let Some(question) = question {
            return Err(ThemeRefusal(question.words()));
        }
    }
    match theme_state(&found.theme.body, found.closed) {
        // Said again after the queue could not be changed.
        Some(ThemeState::Stopped { .. }) => {}
        _ if found.closed => {
            return Err(ThemeRefusal(format!("Theme #{number} is already closed.")))
        }
        _ => {
            let state = ThemeState::Stopped {
                at: now.to_string(),
                queued: waiting.clone(),
            };
            write_body(
                client,
                &found,
                body_with_state(&found.theme.body, Some(&state)),
            )?;
            settle(
                client,
                cache,
                found.theme.number,
                IssueSettlement::NotPlanned,
            )?;
        }
    }
    change_queue(project_root, &waiting, |monitor| {
        monitor.terminal_queue_remove(&waiting, now);
    })
    .map_err(|error| {
        ThemeRefusal(format!(
            "Theme #{number} is stopped, but {} did not leave the queue: {error}",
            named(&waiting)
        ))
    })?;
    Ok(waiting)
}

/// Open a stopped theme and put back the tasks that left the queue with it,
/// behind what waits there now. Answers with those Issues.
pub fn restart(
    client: &dyn IssueClient,
    cache: &Cache,
    project_root: &Path,
    number: u64,
    decided_by: AgentAssignmentDecider,
    now: &str,
) -> Result<Vec<u64>, ThemeRefusal> {
    let found = find(client, number)?;
    let Some(ThemeState::Stopped { queued, .. }) = theme_state(&found.theme.body, found.closed)
    else {
        return Err(ThemeRefusal(format!("Theme #{number} is not stopped.")));
    };
    // The body is open to anyone who can edit the Issue, so only the theme's
    // own open tasks are queued.
    let open = open_issues(&found.theme);
    let mut back: Vec<u64> = Vec::new();
    for number in queued {
        if open.contains(&number) && !back.contains(&number) {
            back.push(number);
        }
    }
    settle(client, cache, found.theme.number, IssueSettlement::Reopened)?;
    change_queue(project_root, &back, |monitor| {
        monitor.terminal_queue_push_decided(&back, "theme restart", Some(decided_by), now);
    })
    .map_err(|error| {
        ThemeRefusal(format!(
            "Theme #{number} is open again, but {} did not go back into the queue: {error}",
            named(&back)
        ))
    })?;
    write_body(client, &found, body_with_state(&found.theme.body, None))?;
    Ok(back)
}

fn named(issues: &[u64]) -> String {
    let issues: Vec<String> = issues.iter().map(|number| format!("#{number}")).collect();
    issues.join(", ")
}

fn open_issues(theme: &ThemeIssue) -> Vec<u64> {
    theme
        .sub_issues
        .iter()
        .filter(|issue| issue.in_repository && issue.state == IssueState::Open)
        .map(|issue| issue.number.0)
        .collect()
}

/// Which of `issues` wait in this computer's queue, in its order.
fn queued(project_root: &Path, issues: &[u64]) -> std::io::Result<Vec<u64>> {
    let path = crate::scheduler_prefs_path_for_repo_path(project_root);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let prefs = crate::load_scheduler_prefs(&path)?;
    Ok(prefs
        .terminal_queues
        .get(&crate::process::current_hostname())
        .into_iter()
        .flat_map(|queue| &queue.entries)
        .map(|entry| entry.number)
        .filter(|number| issues.contains(number))
        .collect())
}

fn change_queue(
    project_root: &Path,
    issues: &[u64],
    change: impl FnOnce(&mut crate::SchedulerState),
) -> std::io::Result<()> {
    if issues.is_empty() {
        return Ok(());
    }
    let path = crate::scheduler_prefs_path_for_repo_path(project_root);
    crate::try_mutate_scheduler_prefs(&path, |prefs| {
        let mut monitor =
            crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs.clone());
        change(&mut monitor);
        *prefs = monitor.prefs();
        Ok(())
    })
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use gwt_core::test_support::ScopedGwtHome;
    use gwt_github::{client::ThemeSubIssue, FakeIssueClient, IssueSnapshot, UpdatedAt};

    use super::*;

    const NOW: &str = "2026-12-26T05:00:00Z";

    fn words(purpose: &str, done_when: &[&str]) -> ThemeWords {
        ThemeWords {
            purpose: purpose.into(),
            done_when: done_when.iter().map(|text| text.to_string()).collect(),
        }
    }

    fn issue(number: u64, body: &str, labels: &[&str]) -> IssueSnapshot {
        IssueSnapshot {
            number: IssueNumber(number),
            author_login: None,
            title: format!("Issue {number}"),
            body: body.into(),
            labels: labels.iter().map(|label| label.to_string()).collect(),
            state: IssueState::Open,
            updated_at: UpdatedAt::new("t"),
            comments: Vec::new(),
        }
    }

    /// Theme #7 with #8 and #9 open and #10 closed under it. It has no theme
    /// label: only the issues under it make it a theme.
    fn themes(body: &str) -> (FakeIssueClient, tempfile::TempDir, Cache) {
        let client = FakeIssueClient::new();
        client.seed(issue(7, body, &["area/gui"]));
        let sub = |number, state| ThemeSubIssue {
            number: IssueNumber(number),
            title: format!("Issue {number}"),
            state,
            cancelled: false,
            closed_at: None,
            url: String::new(),
            in_repository: true,
        };
        client.seed_themes(vec![ThemeIssue {
            number: IssueNumber(7),
            title: "Refresh".into(),
            body: body.into(),
            url: String::new(),
            sub_issues_total: 3,
            sub_issues_completed: 1,
            sub_issues: vec![
                sub(8, IssueState::Open),
                sub(9, IssueState::Open),
                sub(10, IssueState::Closed),
            ],
        }]);
        let temp = tempfile::tempdir().unwrap();
        let cache = Cache::new(temp.path().join("cache"));
        (client, temp, cache)
    }

    fn all_done(client: &FakeIssueClient) {
        let mut themes = client.list_themes().unwrap().themes;
        themes[0].sub_issues_completed = 3;
        for issue in &mut themes[0].sub_issues {
            issue.state = IssueState::Closed;
        }
        client.seed_themes(themes);
    }

    fn body(client: &FakeIssueClient) -> String {
        let FetchResult::Updated(issue) = client.fetch(IssueNumber(7), None).unwrap() else {
            panic!("the theme is readable");
        };
        issue.body
    }

    fn queue(project: &Path) -> Vec<u64> {
        let path = crate::scheduler_prefs_path_for_repo_path(project);
        crate::load_scheduler_prefs(&path)
            .unwrap()
            .terminal_queues
            .values()
            .flat_map(|queue| &queue.entries)
            .map(|entry| entry.number)
            .collect()
    }

    // FR-019: the list is read however a person wrote it, and changing it
    // leaves the rest of the Issue as it is.
    #[test]
    fn the_words_of_a_theme_are_read_and_written_in_the_issue_body() {
        let hand_written = "<!-- note -->\n# Goal\n\nRebuild it.\nIn one pass.\n\n\
             ## 終わりの条件\n\n- [ ] Every screen\n  is new\n- [x] No old screen\n\nLater text.\n\
             \n## More\n\n- not a condition\n";
        let read = theme_words(hand_written);
        assert_eq!(
            read,
            words(
                "Rebuild it.\nIn one pass.",
                &["Every screen is new", "No old screen"]
            )
        );

        let changed = words("Rebuild every screen.", &["Every screen is new"]);
        let written = body_with_words(hand_written, &changed).unwrap();
        assert_eq!(theme_words(&written), changed);
        for kept in [
            "<!-- note -->",
            "# Goal",
            "Later text.",
            "- not a condition",
        ] {
            assert!(written.contains(kept), "{kept} stays in:\n{written}");
        }
        assert!(!written.contains("No old screen"));

        // The list alone comes and goes without touching the rest.
        let plain = "Rebuild it.\n\n<!-- gwt-theme-source {} -->\n";
        let with = body_with_words(plain, &words("Rebuild it.", &["Done"])).unwrap();
        assert_eq!(
            with,
            "Rebuild it.\n\n<!-- gwt-theme-source {} -->\n\n## Done when\n\n- Done\n"
        );
        let without = body_with_words(&with, &words("Rebuild it.", &[])).unwrap();
        assert_eq!(without, plain);

        // The list is never the purpose, wherever it stands.
        let list_first = "## Done when\n- Done\n\nRebuild it.\n";
        assert_eq!(theme_words(list_first), words("Rebuild it.", &["Done"]));
        let written = body_with_words(list_first, &words("New", &["A", "B"])).unwrap();
        assert_eq!(theme_words(&written), words("New", &["A", "B"]));
        assert_eq!(theme_words("## Done when\n- Done"), words("", &["Done"]));
        let written = body_with_words("", &words("New", &["A"])).unwrap();
        assert_eq!(theme_words(&written), words("New", &["A"]));
    }

    #[test]
    fn words_changed_meanwhile_are_not_overwritten() {
        let (client, temp, cache) = themes("Rebuild it.\n");
        let describe = |previous: ThemeWords, new: ThemeWords| {
            change_theme(
                &client,
                &cache,
                temp.path(),
                7,
                &ThemeChange::Describe {
                    words: new,
                    previous,
                },
                AgentAssignmentDecider::User,
            )
        };

        let view = describe(
            words("Rebuild it.", &[]),
            words(
                "Rebuild it all.",
                &[" - Every screen is new ", "", "Every screen is new"],
            ),
        )
        .unwrap();
        assert_eq!(view.themes[0].purpose, "Rebuild it all.");
        assert_eq!(view.themes[0].done_when, ["Every screen is new"]);

        let stale = describe(words("Rebuild it.", &[]), words("Other", &[])).unwrap_err();
        assert!(stale.0.contains("changed meanwhile"), "{}", stale.0);
        for (refused, why) in [
            (words(" ", &[]), "Write what the theme is for first"),
            (words("# Title", &[]), "without headings"),
            (words("Fine", &["hide <!-- this"]), "GitHub hides"),
        ] {
            let current = theme_words(&body(&client));
            let refusal = describe(current, refused).unwrap_err();
            assert!(refusal.0.contains(why), "{}", refusal.0);
        }
        assert_eq!(theme_words(&body(&client)).purpose, "Rebuild it all.");
    }

    // FR-021, FR-022: only what waited leaves the queue, and only that comes
    // back.
    #[test]
    fn stopping_empties_the_queue_of_the_theme_and_starting_again_fills_it() {
        let (client, temp, cache) =
            themes("Rebuild it.\n\n## Done when\n\n- Every screen is new\n");
        let _home = ScopedGwtHome::set(temp.path());
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        change_queue(&project, &[9], |monitor| {
            monitor.terminal_queue_push(&[9, 30, 8], "pm", NOW);
        })
        .unwrap();
        let change = |change| {
            change_theme(
                &client,
                &cache,
                &project,
                7,
                &change,
                AgentAssignmentDecider::User,
            )
        };

        let view = change(ThemeChange::Stop).unwrap();
        assert!(view.themes.is_empty());
        assert_eq!(view.ended.len(), 1);
        assert_eq!(view.ended[0].done_when, ["Every screen is new"]);
        assert!(matches!(
            &view.ended[0].state,
            Some(ThemeState::Stopped { queued, .. }) if *queued == [9, 8]
        ));
        assert_eq!(queue(&project), [30]);
        assert!(client
            .call_log()
            .contains(&"set_state:#7:not_planned".to_string()));
        // Stopping again keeps what is put back later.
        change(ThemeChange::Stop).unwrap();

        let view = change(ThemeChange::Restart).unwrap();
        assert!(view.ended.is_empty());
        assert_eq!(view.themes[0].state, None);
        assert_eq!(queue(&project), [30, 9, 8]);
        assert!(!body(&client).contains("gwt-theme-state"));

        let refusal = change(ThemeChange::Restart).unwrap_err();
        assert!(refusal.0.contains("not stopped"), "{}", refusal.0);
    }

    // pm-agent FR-016: the Project Manager stops it only after the person who
    // put one of its tasks in place agreed. A person needs no question.
    #[test]
    fn stopping_asks_about_a_task_a_person_put_in_its_place() {
        use gwt_core::decision_queue as decisions;

        let (client, temp, cache) = themes("Rebuild it.\n");
        let _home = ScopedGwtHome::set(temp.path());
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        change_queue(&project, &[9], |monitor| {
            monitor.terminal_queue_push(&[30, 8, 9], "pm", NOW);
            monitor.person_moves_in_queue(9, 0, NOW);
        })
        .unwrap();
        let stop = |decided_by| stop(&client, &cache, &project, 7, decided_by, NOW);

        let before = body(&client);
        for _ in 0..2 {
            let refusal = stop(AgentAssignmentDecider::Pm).unwrap_err();
            assert!(refusal.0.contains("nothing was changed"), "{}", refusal.0);
        }
        assert_eq!(queue(&project), [9, 30, 8]);
        assert_eq!(body(&client), before);
        let asked = decisions::list(&project, None, false).unwrap();
        assert_eq!(asked.len(), 1, "asked once");
        assert!(asked[0].materials.contains("It stops theme #7, Refresh."));

        let yes = &asked[0].options[0];
        decisions::answer(&project, &asked[0].id, yes, decisions::AnsweredBy::User).unwrap();
        assert_eq!(stop(AgentAssignmentDecider::Pm).unwrap(), [9, 8]);
        assert_eq!(queue(&project), [30]);
    }

    // The Issue body can be edited by others: no number in it but the theme's
    // own open Issues ever gets into the queue.
    #[test]
    fn starting_again_queues_only_the_open_issues_of_the_theme() {
        let state = ThemeState::Stopped {
            at: NOW.into(),
            queued: vec![99, 10, 8, 8],
        };
        let (client, temp, cache) = themes(&body_with_state("Rebuild it.", Some(&state)));
        let _home = ScopedGwtHome::set(temp.path());
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        write_body(
            &client,
            &find(&client, 7).unwrap(),
            body_with_state("Rebuild it.", Some(&state)),
        )
        .unwrap();
        client
            .set_state(IssueNumber(7), IssueState::Closed, None)
            .unwrap();

        let back = restart(
            &client,
            &cache,
            &project,
            7,
            AgentAssignmentDecider::Pm,
            NOW,
        )
        .unwrap();

        assert_eq!(back, [8]);
        assert_eq!(queue(&project), [8]);
    }

    // FR-023, FR-024.
    #[test]
    fn a_theme_is_finished_with_evidence_and_can_be_opened_again() {
        let (client, temp, cache) =
            themes("Rebuild it.\n\n## Done when\n\n- Every screen is new\n");
        let met = |condition: &str| {
            vec![MetCondition {
                condition: condition.into(),
                evidence: "PR #12 is merged".into(),
            }]
        };
        let refusal = finish_theme(&client, &cache, 7, &met("Every screen is new")).unwrap_err();
        assert!(refusal.0.contains("2 open"), "{}", refusal.0);

        all_done(&client);
        for (given, why) in [
            (Vec::new(), "no evidence was given for Every screen is new"),
            (met("Something else"), "no evidence was given for"),
            (
                [met("Every screen is new"), met("Something else")].concat(),
                "is not a condition",
            ),
        ] {
            let refusal = finish_theme(&client, &cache, 7, &given).unwrap_err();
            assert!(refusal.0.contains(why), "{}", refusal.0);
        }
        assert!(!client
            .call_log()
            .iter()
            .any(|call| call.starts_with("set_state")));

        finish_theme(&client, &cache, 7, &met("Every screen is new")).unwrap();
        assert!(client
            .call_log()
            .contains(&"set_state:#7:completed".to_string()));

        let change = |change| {
            change_theme(
                &client,
                &cache,
                temp.path(),
                7,
                &change,
                AgentAssignmentDecider::User,
            )
        };
        assert!(change(ThemeChange::Restart).is_err(), "it was not stopped");
        let view = change(ThemeChange::Unfinished {
            why: "The phone screen\nis old".into(),
        })
        .unwrap();
        assert!(matches!(
            &view.themes[0].state,
            Some(ThemeState::Reopened { why, .. }) if why == "The phone screen is old"
        ));
        assert_eq!(view.themes[0].done_when, ["Every screen is new"]);
    }

    #[test]
    fn a_deleted_theme_and_a_specification_are_not_ended_themes() {
        let (client, temp, cache) = themes("Rebuild it.\n");
        super::super::delete_theme(&client, &cache, 7, UtcTimestamp::now()).unwrap();
        let view = super::super::load_themes_view(&client, UtcTimestamp::now()).unwrap();
        assert!(view.themes.is_empty() && view.ended.is_empty());

        // Closed on GitHub while the marker says something else.
        let reopened = ThemeState::Reopened {
            at: NOW.into(),
            why: "Not --> yet".into(),
        };
        let body = body_with_state("Rebuild it.", Some(&reopened));
        assert_eq!(theme_state(&body, true), None);
        assert_eq!(theme_state(&body, false), Some(reopened));
        assert_eq!(theme_state("<!-- gwt-theme-state {broken -->", true), None);
        drop(temp);
    }
}
