//! What an Issue's work starts with: its kind, level and reasoning.
//!
//! The Project Manager decides these per Issue; an agent carries none of them
//! (the model-capability-mapping and agent-presets specifications). They are
//! kept apart from the assignment, so they stay when another agent takes over.

use super::*;
use crate::agent_names::{PresetKind, Proficiency, TraitReasoningLevel};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkSettingsAuthor {
    Pm,
    Person,
}

/// Given as the tool, this takes an earlier choice back.
const ANY_TOOL: &str = "any";

/// The values decided for one Issue. A value nobody decided is `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueWorkSettingsChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<PresetKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<Proficiency>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<TraitReasoningLevel>,
    /// The coding tool to prefer. Normally left out: gwt draws one at the
    /// moment the work starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// Why that tool, in one line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_reason: Option<String>,
    /// The finished Issue whose work this one corrects (launch-resolver
    /// FR-037). Such work is a bug fix unless its kind says otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corrects: Option<u64>,
}

/// The longest reason that is kept, in characters.
const LONGEST_TOOL_REASON: usize = 200;

impl IssueWorkSettingsChange {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Whether every given value can be saved. A caller that writes elsewhere
    /// first asks this before it does.
    pub fn check(&self) -> Result<(), String> {
        if self.corrects == Some(0) {
            return Err("corrects must be the number of a finished Issue".into());
        }
        match self.tool.as_deref() {
            None | Some(ANY_TOOL) if self.tool_reason.is_some() => {
                Err("Give tool_reason together with the tool it is for".into())
            }
            None | Some(ANY_TOOL) => Ok(()),
            Some(tool) => crate::agent_names::validate_registration_tool(tool),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueWorkSettingsRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<PresetKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<Proficiency>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<TraitReasoningLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_reason: Option<String>,
    pub decided_by: WorkSettingsAuthor,
    pub decided_at: String,
}

/// What a session of the Issue starts with, with the first value of anything
/// nobody decided.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueWorkSettings {
    pub kind: Option<PresetKind>,
    pub level: Proficiency,
    pub reasoning: TraitReasoningLevel,
    /// A preference, not a limit: at its usage limit another tool of the same
    /// level does the work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// Why that tool, where whoever named it said so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_reason: Option<String>,
    pub level_decided: bool,
    pub reasoning_decided: bool,
    /// What its next start is drawn with (launch-resolver FR-030).
    #[serde(skip)]
    pub ticket: crate::environment_choice::Ticket,
    /// The tool whose usage limit stopped this work, while that limit holds.
    #[serde(skip)]
    pub left_at_limit: Option<String>,
    /// Every main tool of the project is at its usage limit now, so that some
    /// others may do this Level 2 work with a Level 1 model (launch-resolver
    /// FR-029).
    #[serde(skip)]
    pub main_tools_at_limit: bool,
}

impl IssueWorkSettings {
    /// Whether `tool` does this work only because the main tools cannot.
    pub fn is_stand_in(&self, tool: &str) -> bool {
        self.main_tools_at_limit
            && self.level == Proficiency::Level2
            && crate::launch_wizard::model_ranks::stands_in(tool)
    }

    /// The level whose model `tool` starts this work with.
    pub(crate) fn level_on(&self, tool: &str) -> Proficiency {
        match self.is_stand_in(tool) {
            true => Proficiency::Level1,
            false => self.level,
        }
    }
}

/// The settings of one Issue as its screen shows them, with who decided them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueWorkView {
    #[serde(flatten)]
    pub settings: IssueWorkSettings,
    /// `None` while nobody decided anything for the Issue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<WorkSettingsAuthor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<String>,
}

/// The first level of a kind. Work starts low and the Project Manager raises it
/// when the work is returned; only design starts at the top (the agent-presets
/// specification, FR-031). Small and clear work gets Level 1 from the Project
/// Manager, never from here.
pub fn first_level(kind: Option<PresetKind>) -> Proficiency {
    match kind {
        Some(PresetKind::Design) => Proficiency::Level3,
        Some(PresetKind::Implementation | PresetKind::BugFix | PresetKind::Verification) | None => {
            Proficiency::Level2
        }
    }
}

/// The first reasoning of a kind: thinking work starts high, writing work
/// starts at the standard step.
pub fn first_reasoning(kind: Option<PresetKind>) -> TraitReasoningLevel {
    match kind {
        Some(PresetKind::BugFix | PresetKind::Design | PresetKind::Verification) => {
            TraitReasoningLevel::High
        }
        Some(PresetKind::Implementation) | None => TraitReasoningLevel::Standard,
    }
}

impl SchedulerPrefs {
    /// Record what the Project Manager or a person decided. An omitted value
    /// keeps the one decided before.
    pub fn set_issue_work_settings(
        &mut self,
        issue_number: u64,
        change: IssueWorkSettingsChange,
        decided_by: WorkSettingsAuthor,
    ) -> Result<(), String> {
        if issue_number == 0 {
            return Err("Issue number must be positive".into());
        }
        if change.is_empty() {
            return Err("Give at least one of kind, level, reasoning or tool".into());
        }
        change.check()?;
        let reason = change.tool_reason.as_deref().map(|reason| {
            let line = reason.split_whitespace().collect::<Vec<_>>().join(" ");
            line.chars().take(LONGEST_TOOL_REASON).collect::<String>()
        });
        let tool = change.tool.as_deref().map(|tool| {
            (tool != ANY_TOOL)
                .then(|| normalize_scheduler_provider(tool))
                .flatten()
        });
        let before = self.work_settings.get(&issue_number);
        let record = IssueWorkSettingsRecord {
            kind: change
                .kind
                .or(before.and_then(|record| record.kind))
                .or(change.corrects.map(|_| PresetKind::BugFix)),
            level: change.level.or(before.and_then(|record| record.level)),
            reasoning: change
                .reasoning
                .or(before.and_then(|record| record.reasoning)),
            // A tool that is named anew has the reason given with it, or none.
            tool_reason: match tool {
                Some(_) => reason.filter(|reason| !reason.is_empty()),
                None => before.and_then(|record| record.tool_reason.clone()),
            },
            tool: tool.unwrap_or_else(|| before.and_then(|record| record.tool.clone())),
            decided_by,
            decided_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
        };
        self.work_settings.insert(issue_number, record);
        Ok(())
    }

    /// The tools whose usage limit is in force now.
    pub(crate) fn tools_at_limit(&self) -> Vec<String> {
        let now = gwt_core::timestamp::UtcTimestamp::now();
        self.provider_quota_holds
            .keys()
            .filter(|tool| hold_reset_after(&self.provider_quota_holds, tool, now).is_some())
            .cloned()
            .collect()
    }

    /// When this computer put the Issue in its queue. An Issue stays there
    /// while it is worked on.
    pub(crate) fn queued_here_at(&self, issue_number: u64) -> Option<String> {
        self.terminal_queues
            .get(&crate::process::current_hostname())?
            .entries
            .iter()
            .find(|entry| entry.number == issue_number)
            .map(|entry| entry.queued_at.clone())
    }

    pub fn issue_work_settings(&self, issue_number: u64) -> IssueWorkSettings {
        let record = self.work_settings.get(&issue_number);
        let kind = record.and_then(|record| record.kind);
        let level = record.and_then(|record| record.level);
        let reasoning = record.and_then(|record| record.reasoning);
        IssueWorkSettings {
            kind,
            level: level.unwrap_or_else(|| first_level(kind)),
            reasoning: reasoning.unwrap_or_else(|| first_reasoning(kind)),
            tool: record.and_then(|record| record.tool.clone()),
            tool_reason: record.and_then(|record| record.tool_reason.clone()),
            level_decided: level.is_some(),
            reasoning_decided: reasoning.is_some(),
            ticket: Default::default(),
            left_at_limit: None,
            main_tools_at_limit: false,
        }
    }

    pub fn issue_work_view(&self, issue_number: u64) -> IssueWorkView {
        let record = self.work_settings.get(&issue_number);
        IssueWorkView {
            settings: self.issue_work_settings(issue_number),
            decided_by: record.map(|record| record.decided_by),
            decided_at: record.map(|record| record.decided_at.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_undecided_value_starts_from_the_kind_and_an_omitted_one_is_kept() {
        let mut prefs = SchedulerPrefs::default();
        let first = prefs.issue_work_settings(42);
        assert_eq!(first.level, Proficiency::Level2);
        assert_eq!(first.reasoning, TraitReasoningLevel::Standard);
        assert!(!first.level_decided && !first.reasoning_decided);

        let decide = |prefs: &mut SchedulerPrefs, change: serde_json::Value| {
            prefs
                .set_issue_work_settings(
                    42,
                    serde_json::from_value(change).unwrap(),
                    WorkSettingsAuthor::Pm,
                )
                .unwrap();
            prefs.issue_work_settings(42)
        };
        for (kind, level, reasoning) in [
            ("implementation", 2, TraitReasoningLevel::Standard),
            ("bug_fix", 2, TraitReasoningLevel::High),
            ("design", 3, TraitReasoningLevel::High),
            ("verification", 2, TraitReasoningLevel::High),
        ] {
            let settings = decide(&mut prefs, serde_json::json!({ "kind": kind }));
            assert_eq!(settings.reasoning, reasoning, "{kind}");
            assert_eq!(settings.level as usize + 1, level, "{kind}");
        }
        decide(
            &mut prefs,
            serde_json::json!({"level": "level_1", "reasoning": "low"}),
        );
        let kept = decide(&mut prefs, serde_json::json!({"kind": "design"}));
        assert_eq!(
            (kept.level, kept.reasoning, kept.level_decided),
            (Proficiency::Level1, TraitReasoningLevel::Low, true)
        );
        assert_eq!(prefs.issue_work_settings(7), first, "another Issue");
        let shown = prefs.issue_work_view(42);
        assert_eq!(shown.settings, kept);
        assert_eq!(shown.decided_by, Some(WorkSettingsAuthor::Pm));
        assert!(shown.decided_at.is_some());
        assert_eq!(prefs.issue_work_view(7).decided_by, None);

        let named = decide(&mut prefs, serde_json::json!({"tool": "Codex"}));
        assert_eq!(named.tool.as_deref(), Some("codex"));
        let kept = decide(&mut prefs, serde_json::json!({"level": "level_2"}));
        assert_eq!(kept.tool.as_deref(), Some("codex"));
        assert_eq!(
            decide(&mut prefs, serde_json::json!({"tool": "any"})).tool,
            None
        );
        let why = decide(
            &mut prefs,
            serde_json::json!({"tool": "codex", "tool_reason": "Mainly Codex today,\n as you said"}),
        );
        assert_eq!(
            why.tool_reason.as_deref(),
            Some("Mainly Codex today, as you said")
        );
        let named = decide(&mut prefs, serde_json::json!({"tool": "claude"}));
        assert_eq!(named.tool_reason, None, "that reason was for Codex");
        let alone: IssueWorkSettingsChange =
            serde_json::from_value(serde_json::json!({"tool_reason": "why not"})).unwrap();
        assert!(alone.check().is_err());

        let correction = serde_json::json!({"corrects": 7});
        prefs
            .set_issue_work_settings(
                50,
                serde_json::from_value(correction).unwrap(),
                WorkSettingsAuthor::Pm,
            )
            .unwrap();
        assert_eq!(prefs.issue_work_settings(50).kind, Some(PresetKind::BugFix));
        assert!(prefs
            .set_issue_work_settings(
                42,
                IssueWorkSettingsChange {
                    tool: Some("no-such-tool".into()),
                    ..Default::default()
                },
                WorkSettingsAuthor::Pm,
            )
            .is_err());
        assert!(prefs
            .set_issue_work_settings(42, Default::default(), WorkSettingsAuthor::Person)
            .is_err());
    }

    /// A running monitor writes its whole state back. A decision made on disk
    /// since it was read must survive that.
    #[test]
    fn a_monitor_that_read_older_prefs_keeps_a_newer_decision() {
        let mut disk = SchedulerPrefs::default();
        let mut monitor = SchedulerState::with_prefs(SchedulerConfig::default(), disk.clone());
        disk.set_issue_work_settings(
            42,
            IssueWorkSettingsChange {
                level: Some(Proficiency::Level2),
                ..Default::default()
            },
            WorkSettingsAuthor::Pm,
        )
        .unwrap();
        monitor.refresh_disk_owned_prefs(&disk);
        let written = monitor.prefs();
        assert_eq!(written.work_settings, disk.work_settings);
        let saved = serde_json::to_string(&written).unwrap();
        let read: SchedulerPrefs = serde_json::from_str(&saved).unwrap();
        assert_eq!(read.issue_work_settings(42).level, Proficiency::Level2);
    }
}
