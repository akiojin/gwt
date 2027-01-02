//! One task that writes a specification and a plan (pm-agent FR-229).
//!
//! The Project Manager says what the user wants. gwt registers the task under
//! the theme and queues it as design work; the agent that takes it looks for
//! the specification that owns the area, writes the plan and registers the
//! tasks that build it under the same theme. So the PM neither searches nor
//! plans itself, and the planning shows, waits and ends like any other task.

use gwt_github::SpecOpsError;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::{
    agent_names::PresetKind,
    cli::{issue, CliEnv, CliParseError, IssueCommand},
    scheduler::IssueWorkSettingsChange,
    themes::IssueThemeCheck,
};

const OPERATION: &str = "pm.planning_task.create";

/// What `pm.planning_task.create` takes, in the user's language.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanningTask {
    title: String,
    /// What the user wants and what it is for.
    purpose: String,
    /// What is known already: Issues, files, what was tried.
    #[serde(default)]
    materials: Vec<String>,
    /// What has to stay as it is, and the user's rulings.
    #[serde(default)]
    constraints: Vec<String>,
    /// What nobody has decided yet.
    #[serde(default)]
    open_questions: Vec<String>,
    theme_check: IssueThemeCheck,
    /// Its place in the queue, counted from 0; the end when left out.
    #[serde(default)]
    position: Option<usize>,
}

pub(in crate::cli) fn parse(params: &Map<String, Value>) -> Result<PlanningTask, CliParseError> {
    let invalid = |error: String| CliParseError::InvalidJson(format!("{OPERATION}: {error}"));
    let task: PlanningTask = serde_json::from_value(Value::Object(params.clone()))
        .map_err(|error| invalid(error.to_string()))?;
    if task.title.trim().is_empty() || task.purpose.trim().is_empty() {
        return Err(invalid("title and purpose say what to plan".into()));
    }
    task.theme_check.validate().map_err(invalid)?;
    Ok(task)
}

impl PlanningTask {
    fn body(&self) -> String {
        let japanese = crate::narrative::in_japanese();
        let say = |ja: &'static str, en: &'static str| if japanese { ja } else { en };
        let list = |rows: &[String], none: &str| match rows {
            [] => format!("- {none}"),
            rows => rows
                .iter()
                .map(|row| format!("- {}", row.trim()))
                .collect::<Vec<_>>()
                .join("\n"),
        };
        let none = say("なし", "None");
        format!(
            "## {}\n\n{}\n\n## {}\n\n{}\n\n## {}\n\n{}\n\n## {}\n\n{}\n\n## {}\n\n{}\n\n## {}\n\n{}\n",
            say("目的", "Purpose"),
            self.purpose.trim(),
            say("材料", "Material"),
            list(&self.materials, none),
            say("守ること", "Constraints"),
            list(&self.constraints, none),
            say("まだ決まっていないこと", "Not decided yet"),
            list(&self.open_questions, none),
            say("成果", "Result"),
            say(
                "仕様と計画を書き、作る作業を、別々に届けられる課題に分けて登録する。製品のコードは変えない。",
                "Write the specification and the plan, and register the work that builds it as tasks that can each be delivered alone. Change no product code.",
            ),
            say("受け入れ基準", "Acceptance Criteria"),
            say(
                "- [ ] AC-1: (measurement) 仕様と計画が置かれ、`design.check` が `ready` を返す。\n\
- [ ] AC-2: (measurement) 作る作業が、受け入れ基準と順番の付いた課題として登録され、この課題にその一覧がある。\n\
- [ ] AC-3: (measurement) 決まっていないことが残っていない。利用者の答えが要る物には、答えが仕様に書かれている。",
                "- [ ] AC-1: (measurement) The specification and the plan are in place, and `design.check` answers `ready`.\n\
- [ ] AC-2: (measurement) The work that builds it is registered as Issues with acceptance criteria and an order, and this Issue lists them.\n\
- [ ] AC-3: (measurement) Nothing is left undecided. Where the user had to answer, the answer stands in the specification.",
            ),
        )
    }
}

/// Register the task and queue it. Sending the same call again after a part
/// failed finds the Issue it made and goes on from there.
pub(super) fn run<E: CliEnv>(
    env: &mut E,
    task: PlanningTask,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    if !super::caller_is_registered_pm(env.repo_path()) {
        return Err(SpecOpsError::Validation(format!(
            "{OPERATION} requires this project's registered PM"
        )));
    }
    let mut said = String::new();
    // No survey of the specifications comes first: that is the task's own work.
    let (code, number) = issue::create_issue(
        env,
        issue::NewIssue {
            title: task.title.trim().to_owned(),
            body: task.body(),
            labels: Vec::new(),
            owner_spec: None,
            theme_check: Some(task.theme_check.clone()),
        },
        &mut said,
    )?;
    let mut answer = json!({ "issue": number, "theme": task.theme_check.theme });
    if code != 0 {
        answer["left"] = json!([{ "part": "registration", "error": said.trim() }]);
    }
    let mut queued = String::new();
    let push = IssueCommand::MonitorQueuePush {
        project_root: None,
        issue_numbers: vec![number],
        position: task.position,
        force: false,
        agent_member_id: None,
        settings: IssueWorkSettingsChange {
            kind: Some(PresetKind::Design),
            ..Default::default()
        },
    };
    let left = match issue::run(env, push, &mut queued) {
        Ok(0) => {
            answer["queued"] = json!(true);
            None
        }
        Ok(_) => Some(queued.trim().to_owned()),
        Err(error) => Some(error.to_string()),
    };
    let failed = left.is_some() || code != 0;
    if let Some(error) = left {
        answer["queued"] = json!(false);
        let mut parts = answer["left"].as_array().cloned().unwrap_or_default();
        parts.push(json!({ "part": "queue", "error": error }));
        answer["left"] = json!(parts);
    }
    out.push_str(&answer.to_string());
    out.push('\n');
    Ok(i32::from(failed))
}
