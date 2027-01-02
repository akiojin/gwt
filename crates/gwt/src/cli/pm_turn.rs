//! Everything the Project Manager records about a message of the user, in one
//! call (pm-agent FR-227).
//!
//! The PM decides what the message was, which theme it belongs to and what came
//! of it. The user's words, the answer they read and the saved request are
//! gwt's to fill in. Each part is written by the operation it always had, so
//! every check of `pm.report.post`, `pm.theme.record`, `pm.request_tasks.apply`
//! and `pm.status.set` holds here too.

use gwt_core::{
    pm_request_tasks::{Action, Request, TaskDraft, TaskStore},
    user_instruction::{UserInstructionInput, UserInstructionKind},
};
use gwt_github::{ApiError, SpecOpsError};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::{
    self as pm,
    findings::{self, Finding, Findings},
    PmCommand,
};
use crate::cli::{
    hook::pm_reporting::{self, TurnMessage},
    CliEnv, CliParseError,
};
use crate::themes::ThemeDecision;

/// What `pm.turn.record` takes. One decision covers every message of the user
/// that waits, or `messages` holds one for each, oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnRecord {
    answer: Option<String>,
    decisions: Decisions,
    findings: Option<Findings>,
    status: Option<gwt_core::pm_status::PmStatusInput>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Decisions {
    /// Only the status card.
    None,
    ForAll(Box<Decision>),
    Each(Vec<Decision>),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    kind: UserInstructionKind,
    actions: Vec<String>,
    #[serde(default)]
    issue_numbers: Vec<u64>,
    #[serde(default)]
    supersedes: Vec<String>,
    /// The user's words in short, as the saved question.
    #[serde(default)]
    question: Option<String>,
    theme: ThemeInput,
    #[serde(default)]
    request: Option<RequestInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case", deny_unknown_fields)]
enum ThemeInput {
    Create {
        title: String,
        summary: String,
        #[serde(default)]
        done_when: Vec<String>,
    },
    Update {
        number: u64,
        note: String,
    },
    None {
        reason: String,
    },
    Declined {
        reason: String,
    },
}

impl From<ThemeInput> for ThemeDecision {
    fn from(theme: ThemeInput) -> Self {
        match theme {
            ThemeInput::Create {
                title,
                summary,
                done_when,
            } => Self::Create {
                title,
                summary,
                done_when,
            },
            ThemeInput::Update { number, note } => Self::Update { number, note },
            ThemeInput::None { reason } => Self::None { reason },
            ThemeInput::Declined { reason } => Self::Declined { reason },
        }
    }
}

/// What becomes of the saved request: work to follow, or none.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
enum RequestInput {
    NonTask(NonTask),
    Work(Work),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct NonTask {
    non_task: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Work {
    title: String,
    purpose: String,
    completion_conditions: Vec<String>,
    #[serde(default)]
    issue_numbers: Vec<u64>,
    #[serde(default)]
    goal_ids: Vec<String>,
    #[serde(default)]
    assignee: Option<String>,
    #[serde(default)]
    children: Vec<Work>,
}

impl Work {
    fn draft(&self, id: String) -> TaskDraft {
        TaskDraft {
            id,
            title: self.title.clone(),
            purpose: self.purpose.clone(),
            completion_conditions: self.completion_conditions.clone(),
            issue_numbers: self.issue_numbers.clone(),
            goal_ids: self.goal_ids.clone(),
            assignee: self.assignee.clone(),
        }
    }
}

pub(in crate::cli) fn parse(params: &Map<String, Value>) -> Result<TurnRecord, CliParseError> {
    let invalid = |error: String| CliParseError::InvalidJson(format!("pm.turn.record: {error}"));
    let mut decision = params.clone();
    let mut take = |key: &str| decision.remove(key).filter(|value| !value.is_null());
    let answer = take("answer")
        .map(serde_json::from_value::<String>)
        .transpose()
        .map_err(|error| invalid(format!("answer: {error}")))?;
    let status = take("status")
        .map(serde_json::from_value::<gwt_core::pm_status::PmStatusInput>)
        .transpose()
        .map_err(|error| invalid(format!("status: {error}")))?;
    if let Some(status) = &status {
        status
            .validate()
            .map_err(|error| invalid(format!("status: {error}")))?;
    }
    let found = take("findings")
        .map(serde_json::from_value::<Vec<Finding>>)
        .transpose()
        .map_err(|error| invalid(format!("findings: {error}")))?;
    let nothing = take("nothing_to_change")
        .map(serde_json::from_value::<String>)
        .transpose()
        .map_err(|error| invalid(format!("nothing_to_change: {error}")))?;
    let findings = match (found, nothing) {
        (Some(_), Some(_)) => {
            return Err(invalid(
                "give `findings` or `nothing_to_change`, not both".into(),
            ))
        }
        (Some(found), None) => Some(Findings::Found(found)),
        (None, nothing) => nothing.map(Findings::Nothing),
    };
    let each = take("messages");
    let decisions = match each {
        Some(_) if !decision.is_empty() => {
            return Err(invalid(
                "give one decision for all messages, or one for each in `messages`, not both"
                    .into(),
            ))
        }
        Some(each) => Decisions::Each(
            serde_json::from_value(each).map_err(|error| invalid(format!("messages: {error}")))?,
        ),
        None if decision.is_empty() && status.is_some() => Decisions::None,
        None if decision.is_empty() => {
            return Err(CliParseError::MissingFlag("kind|messages|status"))
        }
        None => Decisions::ForAll(Box::new(
            serde_json::from_value(Value::Object(decision))
                .map_err(|error| invalid(error.to_string()))?,
        )),
    };
    Ok(TurnRecord {
        answer,
        decisions,
        findings,
        status,
    })
}

fn refusal(message: impl Into<String>) -> SpecOpsError {
    SpecOpsError::from(ApiError::PermissionDenied {
        message: format!("pm.turn.record: {}", message.into()),
    })
}

/// One part, written by the operation it always had.
fn write<E: CliEnv>(env: &mut E, command: PmCommand) -> Result<Value, String> {
    let mut output = String::new();
    let code = pm::run(env, command, &mut output).map_err(|error| error.to_string())?;
    let value: Value = serde_json::from_str(&output).map_err(|error| error.to_string())?;
    if code == 0 {
        Ok(value)
    } else {
        Err(value["error"]["message"]
            .as_str()
            .map_or_else(|| output.trim().to_owned(), str::to_owned))
    }
}

fn with(issues: &[u64], more: &[u64]) -> Vec<u64> {
    let mut all = issues.to_vec();
    for issue in more {
        if !all.contains(issue) {
            all.push(*issue);
        }
    }
    all
}

/// A turn ends with work for everything that turned out to be wrong in it
/// (pm-agent FR-231). Answers the Issues that fix it.
fn check_findings<E: CliEnv>(
    env: &mut E,
    given: Option<&Findings>,
    words: &[&str],
) -> Result<Vec<u64>, SpecOpsError> {
    let Some(given) = given else {
        return Err(refusal(format!("say what you found. {}", findings::HOW)));
    };
    given.check(env).map_err(refusal)?;
    let sentences: Vec<_> = (words.iter())
        .flat_map(|words| findings::sounding_like_one(words))
        .collect();
    if matches!(given, Findings::Nothing(_))
        && !sentences.is_empty()
        && pm_reporting::looks_again(env.repo_path())
    {
        return Err(refusal(format!(
            "these sentences sound like something to change:\n- {}\nA report of it helps nobody. \
             Decide the repair, register and queue it, and name it in `findings`. If there is \
             really nothing to change, send the same call again; gwt asks this once per turn. {}",
            sentences.join("\n- "),
            findings::HOW,
        )));
    }
    Ok(given.issues())
}

pub(super) fn run<E: CliEnv>(
    env: &mut E,
    record: TurnRecord,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let repo = env.repo_path().to_path_buf();
    if !pm::caller_is_registered_pm(&repo) {
        return Err(refusal("requires this project's registered PM"));
    }
    // What the user wrote waits as a saved request from here on.
    pm_reporting::settle_requests(&repo);
    let turn = pm_reporting::turn_to_record(&repo).map_err(SpecOpsError::LocalIo)?;
    let decisions = match record.decisions {
        Decisions::None => Vec::new(),
        _ if turn.messages.is_empty() => {
            return Err(refusal(
                "no message of the user waits to be recorded; automatic prompts are not",
            ))
        }
        Decisions::ForAll(decision) => vec![*decision; turn.messages.len()],
        Decisions::Each(each) if each.len() == turn.messages.len() => each,
        Decisions::Each(each) => {
            let waiting: Vec<_> = turn.messages.iter().map(TurnMessage::beginning).collect();
            return Err(refusal(format!(
                "`messages` holds {} decisions and {} messages wait, oldest first: {}",
                each.len(),
                waiting.len(),
                waiting.join(", "),
            )));
        }
    };
    let for_all = decisions.len() > 1 && decisions.windows(2).all(|pair| pair[0] == pair[1]);
    let answer = record.answer.or(turn.answer);
    // The newest message is the one the answer is for.
    let to_report = turn
        .messages
        .last()
        .zip(decisions.last())
        .filter(|(message, _)| message.needs_report);
    if to_report.is_some() && answer.is_none() {
        return Err(refusal(
            "the user has no answer yet. Write it as the text that ends this turn, and record \
             after it; or pass the words they already read as `answer`",
        ));
    }

    // Also where another operation saved the report already.
    let checks = !decisions.is_empty() && (record.findings.is_some() || !turn.findings_given);
    let fixes = if checks {
        // The answer, and every message that waits, not only the newest.
        let waiting = (turn.messages.iter())
            .filter(|message| message.needs_report || message.needs_theme)
            .map(|message| message.original.as_str());
        let words: Vec<_> = answer.as_deref().into_iter().chain(waiting).collect();
        check_findings(env, record.findings.as_ref(), &words)?
    } else {
        Vec::new()
    };

    let mut done = json!({});
    let mut left = Vec::new();
    if let Some((message, decision)) = to_report {
        let question = decision.question.clone();
        let told = answer.clone().expect("checked above");
        let report = PmCommand::ReportPost {
            project_root: None,
            kind: gwt_core::pm_report::PmReportKind::Qa,
            question: Some(question.unwrap_or_else(|| message.beginning())),
            body: told.clone(),
            instruction: Some(Box::new(UserInstructionInput {
                original: message.original.clone(),
                summary: String::new(),
                answer: String::new(),
                actions: decision.actions.clone(),
                issue_numbers: with(&decision.issue_numbers, &fixes),
                kind: decision.kind,
                supersedes: decision.supersedes.clone(),
                authorizations: Vec::new(),
            })),
        };
        match write(env, report) {
            Ok(saved) => {
                done["report_id"] = saved["report"]["id"].clone();
                done["instruction_id"] = saved["instruction"]["id"].clone();
            }
            Err(error) => left.push(json!({"part": "report", "error": error})),
        }
    }
    if checks && left.is_empty() {
        let told = answer.as_deref().unwrap_or_default();
        let untold: Vec<_> = (fixes.iter().copied())
            .filter(|issue| !findings::names(told, *issue))
            .collect();
        pm_reporting::findings_were_given(&repo, &untold);
        if !untold.is_empty() {
            done["tell_the_user"] = json!(pm_reporting::tell_of(&untold));
        }
    }

    // One decision for several messages is written to GitHub once.
    let mut written: Option<Option<u64>> = None;
    for (message, decision) in turn.messages.iter().zip(&decisions) {
        if !message.needs_theme {
            continue;
        }
        let theme = ThemeDecision::from(decision.theme.clone());
        let recorded = match written.filter(|_| for_all) {
            Some(number) => {
                let same = match (number, theme) {
                    (Some(number), _) => ThemeDecision::Update {
                        number,
                        note: String::new(),
                    },
                    (None, theme) => theme,
                };
                pm_reporting::record_theme_of(&repo, &message.original, &same, number)
                    .map(|record| json!({ "theme": record }))
                    .map_err(|error| error.to_string())
            }
            None => write(
                env,
                PmCommand::ThemeRecord {
                    original: message.original.clone(),
                    decision: theme,
                },
            ),
        };
        match recorded {
            Ok(saved) => {
                let number = saved["theme"]["number"].as_u64();
                written = Some(number);
                let themes = done["themes"].as_array().cloned().unwrap_or_default();
                done["themes"] = themes
                    .into_iter()
                    .chain([json!({"message": message.beginning(),
                        "decision": saved["theme"]["decision"], "number": number})])
                    .collect();
            }
            Err(error) => {
                left.push(json!({"part": "theme", "message": message.beginning(), "error": error}))
            }
        }
    }

    let mut saved_work = None;
    for (message, decision) in turn.messages.iter().zip(&decisions) {
        let store = TaskStore::for_repo(&repo);
        let state = match store.read() {
            Ok(Some(state)) => state,
            Ok(None) => break,
            Err(error) => {
                left.push(json!({"part": "request", "error": error.to_string()}));
                break;
            }
        };
        let digest = gwt_core::pm_authorization::digest(message.original.as_bytes());
        let Some(source_id) = state
            .pending
            .iter()
            .find(|id| {
                (state.sources.get(*id))
                    .is_some_and(|source| source.authority.prompt_sha256 == digest)
            })
            .cloned()
        else {
            // gwt keeps what it could not save yet, and tries again by itself.
            continue;
        };
        let (reason, action) = match (&decision.request, &saved_work) {
            (Some(RequestInput::Work(_)), Some(root)) if for_all => (
                format!("Part of the request `{root}` of the same turn"),
                Action::ClassifyNonTask {
                    source_id: source_id.clone(),
                },
            ),
            (Some(RequestInput::Work(work)), _) => {
                let id = format!(
                    "req-{}",
                    &gwt_core::pm_authorization::digest(source_id.as_bytes())[..12]
                );
                let children = work
                    .children
                    .iter()
                    .enumerate()
                    .map(|(index, child)| child.draft(format!("{id}-{}", index + 1)))
                    .collect();
                (
                    "The user asked for it in this turn".to_owned(),
                    Action::Decompose {
                        source_id: source_id.clone(),
                        root: work.draft(id),
                        children,
                    },
                )
            }
            (Some(RequestInput::NonTask(none)), _) => (
                none.non_task.clone(),
                Action::ClassifyNonTask {
                    source_id: source_id.clone(),
                },
            ),
            (None, _) => match &decision.theme {
                // Nothing was asked or decided, so there is no work to follow.
                ThemeInput::None { reason } => (
                    reason.clone(),
                    Action::ClassifyNonTask {
                        source_id: source_id.clone(),
                    },
                ),
                _ => {
                    left.push(json!({"part": "request", "message": message.beginning(),
                        "error": "say what becomes of the saved request with `request`: {\"title\",\"purpose\",\"completion_conditions\"} for work to follow, or {\"non_task\":\"why there is none\"}"}));
                    continue;
                }
            },
        };
        let work = match &action {
            Action::Decompose { root, .. } => Some(root.id.clone()),
            _ => None,
        };
        let request = Request {
            operation_id: format!("turn:{source_id}"),
            expected_revision: state.revision,
            reason,
            action,
        };
        match write(
            env,
            PmCommand::RequestTasksApply {
                request: Box::new(request),
            },
        ) {
            Ok(_) => {
                let requests = done["requests"].as_array().cloned().unwrap_or_default();
                done["requests"] = requests
                    .into_iter()
                    .chain([json!({"message": message.beginning(), "task_id": work})])
                    .collect();
                saved_work = saved_work.or(work);
            }
            Err(error) => left
                .push(json!({"part": "request", "message": message.beginning(), "error": error})),
        }
    }

    if let Some(input) = record.status {
        let status = PmCommand::StatusSet {
            project_root: None,
            input,
        };
        match write(env, status) {
            Ok(_) => done["status"] = json!("saved"),
            Err(error) => left.push(json!({"part": "status", "error": error})),
        }
    }

    let ok = left.is_empty();
    let mut response = json!({"schema_version": 1, "ok": ok, "recorded": done});
    if !ok {
        response["left"] = json!(left);
        response["next"] = json!(
            "Send the same call again with what is missing. What is recorded stays as it is."
        );
    }
    out.push_str(&response.to_string());
    out.push('\n');
    Ok(i32::from(!ok))
}
