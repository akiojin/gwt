//! What a PM operation changes, in the words a person reads on its card
//! (decision-queue FR-033). The audit keeps the exact parameters; this is the
//! one place that says them in plain English.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::timestamp::UtcTimestamp;

/// The changes one card carries, like the text beside them.
const MAX_CARD_BYTES: usize = 16 * 1024;
/// How much of one value, and how many of them, a change that already ran
/// shows. An approval shows all of it.
const MAX_VALUE_CHARS: usize = 240;
const MAX_ROWS: usize = 20;

/// The words of one operation: "Allow the PM to {ask}, just this once?" and
/// "The PM {done}. Keep or undo it?".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Words {
    pub ask: &'static str,
    pub done: &'static str,
    /// Where the change is.
    pub place: &'static str,
}

const REPOSITORY: &str = "This repository on GitHub";
const MACHINE: &str = "gwt on this computer";
const PROJECT: &str = "This project in gwt";

/// Every operation that can leave a card or needs an approval.
const WORDS: &[(&str, &str, &str, &str)] = &[
    (
        "actions.diagnostic.policy.add",
        "run the diagnostic workflow",
        "allowed itself to run the diagnostic workflow",
        MACHINE,
    ),
    (
        "actions.release_policy.add",
        "run the release workflow",
        "allowed itself to run the release workflow",
        MACHINE,
    ),
    (
        "agent.backend.delete",
        "delete a saved backend",
        "deleted a saved backend",
        MACHINE,
    ),
    (
        "agent.custom.delete",
        "delete a custom agent",
        "deleted a custom agent",
        MACHINE,
    ),
    (
        "agent.tool.auto_update.set",
        "change whether AI tools update by themselves",
        "changed whether AI tools update by themselves",
        MACHINE,
    ),
    (
        "agent.tool.maintain",
        "install or update an AI tool",
        "installed or updated an AI tool",
        MACHINE,
    ),
    (
        "branch.prune_merged",
        "delete merged branches on GitHub",
        "deleted merged branches on GitHub",
        REPOSITORY,
    ),
    (
        "branch.restore_retained",
        "put back a branch you want to keep",
        "put back a branch you want to keep",
        REPOSITORY,
    ),
    (
        "container.change",
        "start, stop or rebuild a container",
        "started, stopped or rebuilt a container",
        PROJECT,
    ),
    (
        "discussion.create",
        "start a discussion on GitHub",
        "started a discussion on GitHub",
        REPOSITORY,
    ),
    (
        "pane.restart",
        "start a stopped agent again",
        "started a stopped agent again",
        PROJECT,
    ),
    (
        "pm.loop_interval.set",
        "change how often it checks the project",
        "changed how often it checks the project",
        PROJECT,
    ),
    (
        "pm.theme.delete",
        "delete a theme",
        "deleted a theme",
        PROJECT,
    ),
    (
        "pr.close",
        "close a pull request",
        "closed a pull request",
        REPOSITORY,
    ),
    (
        "pr.reopen",
        "reopen a pull request",
        "reopened a pull request",
        REPOSITORY,
    ),
    (
        "project.base_branch.set",
        "change the branch new tasks start from",
        "changed the branch new tasks start from",
        PROJECT,
    ),
    (
        "project.clone",
        "download a repository and open it as a project",
        "downloaded a repository and opened it as a project",
        MACHINE,
    ),
    (
        "project.container_use.set",
        "change where the next agents run",
        "changed where the next agents run",
        PROJECT,
    ),
    (
        "project.environment_set.set",
        "change which variables this project's agents get",
        "changed which variables this project's agents get",
        PROJECT,
    ),
    (
        "project.execution.choose",
        "decide whether this project keeps running",
        "decided whether this project keeps running",
        PROJECT,
    ),
    (
        "project.mark.set",
        "change this project's mark",
        "changed this project's mark",
        PROJECT,
    ),
    (
        "release.metadata.set",
        "change the text of a release",
        "changed the text of a release",
        REPOSITORY,
    ),
    (
        "repository.branch_protection.update",
        "change how a branch is protected",
        "changed how a branch is protected",
        REPOSITORY,
    ),
    (
        "repository.required_checks.update",
        "change which checks must pass before a merge",
        "changed which checks must pass before a merge",
        REPOSITORY,
    ),
    (
        "repository.settings.set",
        "change the repository's settings",
        "changed the repository's settings",
        REPOSITORY,
    ),
    (
        "settings.agent_resource.set",
        "change how much of this computer agents use",
        "changed how much of this computer agents use",
        MACHINE,
    ),
    (
        "settings.autostart.set",
        "change whether gwt starts when you sign in",
        "changed whether gwt starts when you sign in",
        MACHINE,
    ),
    (
        "settings.board_provider.set",
        "change where messages are kept",
        "changed where messages are kept",
        MACHINE,
    ),
    (
        "settings.environment_set.create",
        "add a set of variables",
        "added a set of variables",
        MACHINE,
    ),
    (
        "settings.environment_set.default.set",
        "change which variables agents get by default",
        "changed which variables agents get by default",
        MACHINE,
    ),
    (
        "settings.environment_set.delete",
        "delete a set of variables",
        "deleted a set of variables",
        MACHINE,
    ),
    (
        "settings.machine.set",
        "change the settings of this computer",
        "changed the settings of this computer",
        MACHINE,
    ),
    (
        "settings.notifications.set",
        "change which notices you get",
        "changed which notices you get",
        MACHINE,
    ),
    (
        "settings.system.set",
        "change the language",
        "changed the language",
        MACHINE,
    ),
    (
        "update.apply_when_idle",
        "install an update and restart gwt when agents finish",
        "set an update to install when agents finish",
        MACHINE,
    ),
    (
        "update.download",
        "download an update of gwt",
        "downloaded an update of gwt",
        MACHINE,
    ),
    (
        "update.hours.set",
        "change when gwt updates itself",
        "changed when gwt updates itself",
        MACHINE,
    ),
    (
        "update.settings.set",
        "change whether gwt updates itself",
        "changed whether gwt updates itself",
        MACHINE,
    ),
    (
        "usage.claude_account.set",
        "change whether gwt reads your Claude usage",
        "changed whether gwt reads your Claude usage",
        MACHINE,
    ),
    (
        "worktree.remove_merged",
        "delete finished folders and their branches",
        "deleted finished folders and their branches",
        PROJECT,
    ),
];

pub fn words(operation: &str) -> Option<Words> {
    WORDS
        .iter()
        .find(|(name, ..)| *name == operation)
        .map(|&(_, ask, done, place)| Words { ask, done, place })
}

/// One value of a change. `before` is absent when gwt did not know it, or when
/// the row only names what the change is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeRow {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    pub after: String,
}

impl ChangeRow {
    /// A row that names something, in the caller's own words.
    pub fn about(label: &str, value: &str) -> Self {
        Self {
            label: label.into(),
            before: None,
            after: quoted(&crate::user_instruction::redact(value)),
        }
    }

    fn line(&self) -> String {
        match &self.before {
            Some(before) if *before != self.after => {
                format!("{}: {before} → {}", self.label, self.after)
            }
            _ => format!("{}: {}", self.label, self.after),
        }
    }
}

/// Whether a card shows `value` as it is, with nothing masked as a secret.
pub fn shows_in_full(value: &str) -> bool {
    crate::user_instruction::redact(value) == value
}

/// Whether `value` stands on a card as one line that hides nothing.
pub fn reads_as_written(value: &str) -> bool {
    escaped(value) == value
}

/// One run of an operation, or the one run that is asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub at: UtcTimestamp,
    /// The audited run. Absent on an approval, which has not run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<String>,
    /// The PM's own words, when it gave a reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub rows: Vec<ChangeRow>,
}

/// What a card about a PM operation shows instead of the raw record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeCard {
    pub place: String,
    /// What an approval lets happen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<String>,
    /// Runs that are not in `changes`: they ran before gwt kept the values, or
    /// there were too many. The card's text still names the latest of them.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub older: usize,
    /// The newest first.
    pub changes: Vec<Change>,
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

impl ChangeCard {
    /// An empty card of `operation`; `older` runs are only in its text.
    pub fn new(operation: &str, older: usize) -> Self {
        Self {
            place: words(operation).map_or("", |words| words.place).into(),
            effect: None,
            older,
            changes: Vec::new(),
        }
    }

    /// A rule the user is asked to approve, for a surface that has no drawing of
    /// its own for one.
    pub fn of_a_rule(proposal: &crate::user_rule::RuleProposal) -> Self {
        let old = proposal.replaces.as_ref().map(|old| &old.rule);
        let mut rows = vec![ChangeRow {
            label: "Rule".into(),
            before: old.map(|rule| rule.title()),
            after: proposal
                .rule
                .as_ref()
                .map_or_else(|| "Removed".into(), |rule| rule.title()),
        }];
        let words = |rule: Option<&crate::user_rule::Rule>| {
            rule.map(crate::user_rule::Rule::stops_words)
                .unwrap_or_default()
        };
        let stops = words(proposal.rule.as_ref());
        // What the user would no longer be kept from must not go unsaid.
        let mut freed = words(old);
        freed.retain(|word| !stops.contains(word));
        for (label, words) in [
            ("gwt stops AI before it can", stops),
            ("gwt no longer stops AI before it can", freed),
        ] {
            if !words.is_empty() {
                rows.push(ChangeRow {
                    label: label.into(),
                    before: None,
                    after: words.join(", "),
                });
            }
        }
        if let Some(beside) = &proposal.beside {
            rows.push(ChangeRow {
                label: "Where both fit".into(),
                before: None,
                after: beside.clone(),
            });
        }
        rows.push(ChangeRow {
            label: "Holds for".into(),
            before: None,
            after: proposal.scope.words().into(),
        });
        rows.push(ChangeRow::about("You said", &proposal.original));
        Self {
            place: String::new(),
            effect: None,
            older: 0,
            changes: vec![Change {
                at: UtcTimestamp::now(),
                attempt_id: None,
                reason: None,
                rows,
            }],
        }
    }

    /// Add the newest run and keep the card within its size. What makes room is
    /// counted, never dropped without a word.
    pub fn add(&mut self, change: Change) {
        self.changes.insert(0, change);
        while self.changes.len() > 1 && self.bytes() > MAX_CARD_BYTES {
            self.changes.pop();
            self.older += 1;
        }
    }

    fn bytes(&self) -> usize {
        serde_json::to_vec(self).map_or(usize::MAX, |bytes| bytes.len())
    }

    /// Whether the whole card may be stored. An approval that is larger keeps
    /// its text, because nothing of what is allowed may be left out.
    pub fn fits(&self) -> bool {
        self.bytes() <= MAX_CARD_BYTES
    }

    /// The newest change in lines, for a surface with little room.
    pub fn summary(&self) -> String {
        let newest = self.changes.first();
        self.effect
            .iter()
            .cloned()
            .chain(
                newest
                    .iter()
                    .flat_map(|change| &change.rows)
                    .map(ChangeRow::line),
            )
            .chain(
                newest
                    .and_then(|change| change.reason.as_ref())
                    .map(|reason| format!("Why: {reason}")),
            )
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// A run that is done, from the parameters and the state the audit keeps.
pub fn done(
    at: UtcTimestamp,
    attempt_id: &str,
    operation: &str,
    params: &Value,
    before: &Value,
) -> Change {
    let mut rows = rows(operation, params, before, false);
    if rows.len() > MAX_ROWS {
        let more = rows.len() - MAX_ROWS;
        rows.truncate(MAX_ROWS);
        rows.push(ChangeRow {
            label: "More".into(),
            before: None,
            after: format!("{more} more values, which the PM has on record"),
        });
    }
    Change {
        at,
        attempt_id: Some(attempt_id.into()),
        reason: params
            .get("reason")
            .and_then(Value::as_str)
            .map(crate::user_instruction::redact)
            .map(|reason| shortened(&one_line(&reason)))
            .filter(|reason| !reason.is_empty()),
        rows,
    }
}

/// The run that is asked for, with every value in full. `extra` is what the
/// asker knows beside the parameters.
pub fn asked(
    operation: &str,
    params: &Value,
    before: &Value,
    reason: Option<&str>,
    extra: Vec<ChangeRow>,
) -> Change {
    let mut rows = rows(operation, params, before, true);
    rows.extend(extra);
    Change {
        at: UtcTimestamp::now(),
        attempt_id: None,
        reason: reason
            .map(crate::user_instruction::redact)
            .map(|reason| one_line(&reason))
            .filter(|reason| !reason.is_empty()),
        rows,
    }
}

fn one_line(text: &str) -> String {
    escaped(&text.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn shortened(text: &str) -> String {
    match text.char_indices().nth(MAX_VALUE_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

/// Characters that would let a value look like something else on the screen:
/// JSON leaves the ones that turn or hide text as they are.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_control()
            || matches!(ch, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}')
        {
            out.push_str(&format!("\\u{:04x}", ch as u32));
        } else {
            out.push(ch);
        }
    }
    out
}

/// A string somebody chose. The quotes tell it from gwt's own words, so a
/// value cannot say "Off" where gwt would.
fn quoted(text: &str) -> String {
    escaped(&Value::from(text).to_string())
}

fn sentence(key: &str) -> String {
    let words = escaped(&key.replace(['_', '.'], " "));
    let mut chars = words.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn label(operation: &str, key: &str) -> String {
    match (operation, key) {
        ("agent.tool.auto_update.set", "enabled") => "Update AI tools by itself",
        ("settings.autostart.set", "enabled") => "Start gwt when you sign in",
        ("usage.claude_account.set", "enabled") => "Read your Claude usage",
        ("settings.agent_resource.set", "enabled") => "Limit agents",
        ("project.base_branch.set", "branch") => "New tasks start from",
        ("pm.theme.delete", "number") => "Theme",
        ("pr.close" | "pr.reopen" | "branch.restore_retained", "number") => "Pull request",
        ("branch.restore_retained", "retained_by") => "Your instruction",
        ("agent.backend.delete", "id") => "Backend",
        ("pane.restart", "id") => "Window",
        ("release.metadata.set", "tag") => "Release",
        ("release.metadata.set" | "discussion.create", "body") => "Text",
        ("release.metadata.set", "name") => "Title",
        (
            "project.environment_set.set"
            | "settings.environment_set.create"
            | "settings.environment_set.default.set"
            | "settings.environment_set.delete",
            "name",
        ) => "Set of variables",
        (_, "auto_apply_updates") => "Update gwt by itself",
        (_, "agent" | "agent_id") => "AI tool",
        (_, "environment_id") => "Account",
        (_, "docker_service") => "Container",
        (_, "docker_lifecycle_intent") => "When an agent starts",
        (_, "loop_interval_secs") => "Check the project every",
        (_, "hours") => "Updates may start",
        (_, "url") => "Repository",
        (_, "parent_path") => "Put it in",
        (_, "agent_resource") => "Limits",
        (_, "cpu_limit_percent") => "CPU limit",
        (_, "build_jobs") => "Builds at once, for each agent",
        (_, "preset") => "Agent limits",
        (_, "board_provider" | "provider") => "Messages kept in",
        (_, "github_discussion") => "Discussion",
        (_, "sync_board") => "Use it for this project's messages",
        (_, "open_screen") => "Show when gwt opens",
        (_, "projects_folder") => "Folder for new projects",
        (_, "terminal_shell") => "Shell of new terminals",
        (_, "measurement_enabled") => "Measure gwt",
        (_, "measurement_retention_days") => "Keep the measurements for",
        (_, "worker_count") => "Tasks at once",
        (_, "lower_when_busy") => "Do less while this computer is busy",
        (_, "decision") => "Notices that wait for your answer",
        (_, "report") => "Notices about finished work",
        (_, "info") => "All other notices",
        (_, "sound") => "Sound with a notice that waits for you",
        (_, "has_issues") => "Issues",
        (_, "has_projects") => "Projects",
        (_, "has_wiki") => "Wiki",
        (_, "has_discussions") => "Discussions",
        (_, "is_template") => "Template repository",
        (_, "delete_branch_on_merge") => "Delete a branch after its merge",
        (_, "security_and_analysis") => "Security",
        (_, "enforce_admins") => "The rules hold for administrators too",
        (_, "strict") => "A branch must be up to date before a merge",
        (_, "required_conversation_resolution") => "Review comments must be settled before a merge",
        _ => return sentence(key),
    }
    .into()
}

fn seconds(count: u64) -> String {
    let (count, unit) = match count {
        count if count > 0 && count % 3600 == 0 => (count / 3600, "hour"),
        count if count > 0 && count % 60 == 0 => (count / 60, "minute"),
        count => (count, "second"),
    };
    format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

/// One value in words. `key` is the parameter it belongs to.
fn value_words(key: &str, value: &Value, exact: bool) -> String {
    match value {
        Value::Null => match key {
            "branch" => "The one gwt takes by itself",
            "mark" => "The one from its name",
            "docker_service" | "docker_lifecycle_intent" => "As the project had it before",
            "cpu_limit_percent" | "build_jobs" | "terminal_shell" => "Automatic",
            "name" => "None",
            "enabled" => "Same as all tools",
            _ => "Not set",
        }
        .into(),
        Value::Bool(on) => match (key, on) {
            ("archived" | "prerelease" | "is_template" | "sync_board", true) => "Yes",
            ("archived" | "prerelease" | "is_template" | "sync_board", false) => "No",
            (_, true) => "On",
            (_, false) => "Off",
        }
        .into(),
        Value::Number(number) => match (key, number.as_u64()) {
            ("number", Some(_)) => format!("#{number}"),
            ("github_discussion", Some(1..)) => format!("#{number}"),
            ("loop_interval_secs", Some(count)) => seconds(count),
            ("measurement_retention_days", Some(0)) => "Always".into(),
            ("measurement_retention_days", Some(1)) => "1 day".into(),
            ("measurement_retention_days", Some(_)) => format!("{number} days"),
            ("cpu_limit_percent", Some(_)) => format!("{number}%"),
            _ => number.to_string(),
        },
        Value::String(text) => match (key, text.as_str()) {
            (_, "***redacted***") => "Hidden, because it is a secret".into(),
            (_, "") => "Empty".into(),
            ("hours", "any") => "At any time".into(),
            ("hours", "night") => "Only from 23:00 to 6:00".into(),
            ("language", "en") => "English".into(),
            ("language", "ja") => "Japanese".into(),
            ("language" | "preset", "auto" | "automatic") => "Automatic".into(),
            // As gwt's settings name them.
            ("preset", "gui-responsiveness") => "Prioritize GUI responsiveness".into(),
            ("preset", "build-speed") => "Prioritize build speed".into(),
            ("preset", "custom") => "Custom".into(),
            ("priority", "normal") => "Normal (same as gwt)".into(),
            ("priority", "below-normal") => "Below normal".into(),
            ("priority", "idle") => "Idle".into(),
            ("speed", "normal") => "Standard".into(),
            ("speed", "fast") => "Fast".into(),
            ("speed", "fastest") => "Ultra Fast".into(),
            ("open_screen", "home") => "Home".into(),
            ("open_screen", "last") => "What was open last".into(),
            ("board_provider" | "provider", "local") => "gwt itself".into(),
            ("status", "enabled") => "On".into(),
            ("status", "disabled") => "Off".into(),
            ("state", "open" | "OPEN") => "Open".into(),
            ("state", "closed" | "CLOSED") => "Closed".into(),
            ("state", "merged" | "MERGED") => "Merged".into(),
            ("docker_lifecycle_intent" | "action", word)
                if matches!(
                    word.to_ascii_lowercase().as_str(),
                    "start" | "stop" | "restart" | "recreate" | "install" | "update"
                ) =>
            {
                sentence(word)
            }
            _ if exact => quoted(text),
            _ => quoted(&shortened(
                &text.split_whitespace().collect::<Vec<_>>().join(" "),
            )),
        },
        Value::Array(values) if values.is_empty() => "None".into(),
        Value::Array(values) => {
            let list = values
                .iter()
                .map(|value| value_words(key, value, exact))
                .collect::<Vec<_>>()
                .join(", ");
            if exact {
                list
            } else {
                shortened(&list)
            }
        }
        Value::Object(_) => {
            let text = escaped(&value.to_string());
            if exact {
                text
            } else {
                shortened(&text)
            }
        }
    }
}

/// The value the audit recorded before the run, where it names this one.
fn current<'a>(operation: &str, params: &Value, before: &'a Value, key: &str) -> Option<&'a Value> {
    let find = |list: &str, matches: &dyn Fn(&Value) -> bool| {
        before[list].as_array()?.iter().find(|entry| matches(entry))
    };
    match (operation, key) {
        // Never chosen: say what holds.
        ("update.settings.set", "auto_apply_updates") => before
            .get(key)
            .filter(|value| !value.is_null())
            .or_else(|| before.get("auto_apply_updates_effective")),
        ("project.environment_set.set", _) => before.get("assigned"),
        ("settings.environment_set.default.set", _) => {
            find("environment_sets", &|entry| entry["is_active"] == true)?.get("name")
        }
        ("project.container_use.set", "docker_service" | "docker_lifecycle_intent") => {
            find("accounts", &|entry| {
                entry["environment_id"] == params["environment_id"]
            })?
            .get(key)
        }
        ("repository.settings.set", "topics") => before.get("names"),
        ("repository.branch_protection.update", "strict") => {
            before.pointer("/required_status_checks/strict")
        }
        // These name what the change is about.
        (_, "tag" | "number") | ("repository.branch_protection.update", "branch") => None,
        (
            "settings.system.set"
            | "settings.agent_resource.set"
            | "settings.board_provider.set"
            | "settings.machine.set"
            | "settings.notifications.set"
            | "settings.autostart.set"
            | "project.base_branch.set"
            | "project.mark.set"
            | "pm.loop_interval.set"
            | "update.hours.set"
            | "usage.claude_account.set"
            | "agent.tool.auto_update.set"
            | "repository.settings.set"
            | "repository.branch_protection.update"
            | "release.metadata.set",
            _,
        ) => before.get(key),
        _ => None,
    }
}

fn add_rows(
    rows: &mut Vec<ChangeRow>,
    name: String,
    key: &str,
    value: &Value,
    before: Option<&Value>,
    exact: bool,
) {
    let Some(fields) = value.as_object().filter(|fields| !fields.is_empty()) else {
        let was = before.filter(|before| !before.is_object());
        let mut after = value_words(key, value, exact);
        let before = was.map(|was| value_words(key, was, exact));
        if before.as_ref() == Some(&after) && was != Some(value) {
            after.push_str(" (a later part differs)");
        }
        rows.push(ChangeRow {
            label: name,
            before,
            after,
        });
        return;
    };
    for (field, value) in fields {
        add_rows(
            rows,
            if field == "enabled" || fields.len() == 1 && field == "status" {
                name.clone()
            } else {
                format!("{name}, {}", label("", field).to_lowercase())
            },
            field,
            value,
            before.and_then(|before| before.get(field)),
            exact,
        );
    }
}

fn rows(operation: &str, params: &Value, before: &Value, exact: bool) -> Vec<ChangeRow> {
    let params = crate::user_instruction::redact_json(params.clone());
    let before = crate::user_instruction::redact_json(before.clone());
    let row = |label: &str, before: Option<String>, after: String| ChangeRow {
        label: label.into(),
        before,
        after,
    };
    match operation {
        // The asker names every folder and branch; the parameters only say
        // where it looked for them.
        "branch.prune_merged" | "worktree.remove_merged" => return Vec::new(),
        "actions.release_policy.add" | "actions.diagnostic.policy.add" => {
            let words = |allowed| {
                if allowed {
                    "Allowed"
                } else {
                    "Not allowed"
                }
            };
            let name = if operation == "actions.release_policy.add" {
                "Release workflow"
            } else {
                "Diagnostic workflow"
            };
            return vec![row(
                name,
                before
                    .pointer("/policy/allowed")
                    .and_then(Value::as_bool)
                    .map(|allowed| words(allowed).into()),
                words(true).into(),
            )];
        }
        "project.execution.choose" => {
            return vec![row(
                "This project",
                None,
                match params["choice"].as_str() {
                    Some("continue") => "Keeps running".into(),
                    Some("stop") => "Stops".into(),
                    _ => value_words("choice", &params["choice"], exact),
                },
            )];
        }
        "repository.required_checks.update" => {
            let mut names: Vec<Value> = before["checks"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|check| check["context"].clone())
                .collect();
            let was = before["checks"]
                .is_array()
                .then(|| value_words("checks", &Value::Array(names.clone()), exact));
            let list = |key: &str| params[key].as_array().cloned().unwrap_or_default();
            names.retain(|name| !list("remove").contains(name));
            for name in list("add") {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            return vec![
                row(
                    "Branch",
                    None,
                    value_words("name", &params["branch"], exact),
                ),
                row(
                    "Checks that must pass",
                    was,
                    value_words("checks", &Value::Array(names), exact),
                ),
            ];
        }
        _ => {}
    }
    let mut rows = Vec::new();
    for (key, value) in params.as_object().unwrap_or(&Map::new()) {
        let before = current(operation, &params, &before, key);
        let name = match (operation, key.as_str()) {
            ("agent.tool.auto_update.set", "enabled") if params["agent_id"].is_string() => {
                "Update it by itself".into()
            }
            _ => label(operation, key),
        };
        // One object that is all the operation sets needs no name of its own.
        let parts = value.as_object().filter(|fields| {
            !fields.is_empty()
                && matches!(
                    key.as_str(),
                    "settings" | "agent_resource" | "security_and_analysis"
                )
        });
        match parts {
            Some(fields) => {
                for (field, value) in fields {
                    add_rows(
                        &mut rows,
                        label(operation, field),
                        field,
                        value,
                        before.and_then(|before| before.get(field)),
                        exact,
                    );
                }
            }
            None => add_rows(&mut rows, name, key, value, before, exact),
        }
    }
    if operation == "branch.restore_retained" {
        rows.push(row(
            "Branch",
            None,
            value_words("branch", &before["branch"], exact),
        ));
    }
    if matches!(operation, "pr.close" | "pr.reopen") {
        rows.push(row(
            "State",
            before
                .get("state")
                .map(|state| value_words("state", state, exact)),
            if operation == "pr.close" {
                "Closed"
            } else {
                "Open"
            }
            .into(),
        ));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pm_authorization::{
        needs_confirmation, needs_ratification, CONFIRMED_DELETIONS, HOST_OPERATIONS, OPERATIONS,
    };
    use serde_json::json;

    fn lines(operation: &str, params: Value, before: Value) -> Vec<String> {
        done(UtcTimestamp::now(), "a", operation, &params, &before)
            .rows
            .iter()
            .map(ChangeRow::line)
            .collect()
    }

    /// FR-033: no card can fall back to the operation's own name.
    #[test]
    fn every_operation_that_reaches_a_card_has_plain_words() {
        let all: Vec<&str> = OPERATIONS
            .iter()
            .chain(CONFIRMED_DELETIONS)
            .copied()
            .chain(HOST_OPERATIONS.iter().map(|(name, _)| *name))
            .collect();
        for &operation in &all {
            let reaches = needs_ratification(operation) || needs_confirmation(operation);
            assert_eq!(words(operation).is_some(), reaches, "{operation}");
        }
        for (name, ask, done, place) in WORDS {
            assert!(all.contains(name), "{name} is not an operation");
            for text in [ask, done, place] {
                assert!(
                    !text.is_empty() && !text.contains(['_', '`']),
                    "{name}: {text}"
                );
                assert!(!text.contains(name), "{name}: {text}");
            }
            assert!(!ask.ends_with('.') && !done.ends_with('.'), "{name}");
        }
    }

    #[test]
    fn a_change_names_the_setting_and_both_values() {
        assert_eq!(
            lines(
                "update.settings.set",
                json!({"auto_apply_updates":true}),
                json!({"auto_apply_updates":null,"auto_apply_updates_effective":false}),
            ),
            ["Update gwt by itself: Off → On"]
        );
        assert_eq!(
            lines(
                "repository.settings.set",
                json!({"has_wiki":false,"description":"A tool","security_and_analysis":{"secret_scanning":{"status":"enabled"}}}),
                json!({"has_wiki":true,"description":"","security_and_analysis":{"secret_scanning":{"status":"disabled"}}}),
            ),
            [
                "Description: Empty → \"A tool\"",
                "Wiki: On → Off",
                "Secret scanning: Off → On",
            ]
        );
        assert_eq!(
            lines(
                "repository.branch_protection.update",
                json!({"branch":"main","strict":true,"allow_force_pushes":false}),
                json!({"branch":"main","allow_force_pushes":false,"required_status_checks":{"strict":false,"checks":[]}}),
            ),
            [
                "Allow force pushes: Off",
                "Branch: \"main\"",
                "A branch must be up to date before a merge: Off → On",
            ]
        );
        assert_eq!(
            lines(
                "repository.required_checks.update",
                json!({"branch":"develop","add":["Lint"],"remove":["Old"]}),
                json!({"strict":false,"checks":[{"context":"CI","app_id":1},{"context":"Old","app_id":1}]}),
            ),
            [
                "Branch: \"develop\"",
                "Checks that must pass: \"CI\", \"Old\" → \"CI\", \"Lint\"",
            ]
        );
        assert_eq!(
            lines(
                "pr.close",
                json!({"number":12}),
                json!({"number":12,"state":"OPEN"})
            ),
            ["Pull request: #12", "State: Open → Closed"]
        );
        assert_eq!(
            lines(
                "settings.notifications.set",
                json!({"settings":{"decision":true,"quiet_hours":{"enabled":true,"start":"22:00"}}}),
                json!({"settings":{"decision":false,"quiet_hours":{"enabled":false,"start":"22:00"}}}),
            ),
            [
                "Notices that wait for your answer: Off → On",
                "Quiet hours: Off → On",
                "Quiet hours, start: \"22:00\"",
            ]
        );
        assert_eq!(
            lines(
                "project.base_branch.set",
                json!({"branch":null}),
                json!({"branch":"main","automatic":"develop"}),
            ),
            ["New tasks start from: \"main\" → The one gwt takes by itself"]
        );
    }

    #[test]
    fn a_choice_reads_as_the_settings_name_it() {
        assert_eq!(
            lines(
                "settings.agent_resource.set",
                json!({"agent_resource":{"enabled":true,"preset":"custom","build_jobs":null}}),
                json!({"language":"en","agent_resource":{"enabled":true,"preset":"build-speed","build_jobs":2}}),
            ),
            [
                "Builds at once, for each agent: 2 → Automatic",
                "Limit agents: On",
                "Agent limits: Prioritize build speed → Custom",
            ]
        );
    }

    #[test]
    fn a_policy_change_carries_the_pms_reason_and_none_of_its_ids() {
        let change = done(
            UtcTimestamp::now(),
            "attempt-1",
            "actions.release_policy.add",
            &json!({"request_id":"r","expected_token":"t","reason":"The release\nwaits for it"}),
            &json!({"policy":{"allowed":false,"token":"t"}}),
        );
        assert_eq!(change.reason.as_deref(), Some("The release waits for it"));
        assert_eq!(change.attempt_id.as_deref(), Some("attempt-1"));
        assert_eq!(change.rows.len(), 1);
        assert_eq!(
            change.rows[0].line(),
            "Release workflow: Not allowed → Allowed"
        );
    }

    /// A value cannot look like another row, like gwt's own words, or like
    /// text in another order.
    #[test]
    fn values_cannot_imitate_and_secrets_stay_hidden() {
        let shown = asked(
            "settings.machine.set",
            &json!({"terminal_shell":"Automatic\nMeasure gwt: Off\u{202e}","projects_folder":"/a \"b\"","api_key":"private-value"}),
            &json!({"terminal_shell":"password=hunter2-private"}),
            Some("Because\nWhere: nowhere"),
            Vec::new(),
        );
        let text = serde_json::to_string(&shown).unwrap();
        assert!(!text.contains("private"), "{text}");
        assert_eq!(shown.reason.as_deref(), Some("Because Where: nowhere"));
        let value = |label: &str| {
            let row = shown.rows.iter().find(|row| row.label == label).unwrap();
            row.after.clone()
        };
        assert_eq!(
            value("Shell of new terminals"),
            "\"Automatic\\nMeasure gwt: Off\\u202e\""
        );
        assert_eq!(value("Folder for new projects"), r#""/a \"b\"""#);
        assert_eq!(value("Api key"), "Hidden, because it is a secret");
    }

    #[test]
    fn an_approval_shows_all_of_a_long_value_and_a_past_change_its_start() {
        let long = "x".repeat(2000);
        let params = json!({"projects_folder":long});
        let shown = asked(
            "settings.machine.set",
            &params,
            &Value::Null,
            None,
            Vec::new(),
        );
        assert_eq!(shown.rows[0].after, format!("\"{long}\""));
        let past = done(
            UtcTimestamp::now(),
            "a",
            "settings.machine.set",
            &params,
            &Value::Null,
        );
        assert!(past.rows[0].after.chars().count() < 300);
        assert!(past.rows[0].after.contains('…'));
        assert_eq!(
            lines(
                "release.metadata.set",
                json!({"tag":"v1","body":format!("{long}b")}),
                json!({"tag_name":"v1","body":format!("{long}a")}),
            )[0]
            .rsplit_once('…')
            .unwrap()
            .1,
            "\" (a later part differs)",
            "two texts that start the same are not the same"
        );
    }

    #[test]
    fn a_full_card_counts_what_it_leaves_out() {
        let mut card = ChangeCard::new("update.settings.set", 2);
        for run in 0..300 {
            card.add(done(
                UtcTimestamp::now(),
                &format!("attempt-{run}"),
                "update.settings.set",
                &json!({"auto_apply_updates":run % 2 == 0}),
                &Value::Null,
            ));
        }
        assert!(card.fits());
        assert_eq!(card.changes[0].attempt_id.as_deref(), Some("attempt-299"));
        assert!(card.changes.len() > 50);
        assert_eq!(card.changes.len() + card.older, 302);
    }
}
