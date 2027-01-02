//! What one supervision round of the Project Manager looks at, in one call
//! (pm-agent FR-230).
//!
//! The PM used to read ten operations for a round and to write a script that
//! picked the few fields it needs out of answers of a hundred kilobytes. gwt
//! reads them here, keeps what a round can act on, and says only what differs
//! from the round before. Each part is read by the operation it always had, so
//! its checks and read receipts hold here too, and a part that cannot be read
//! is named instead of taken for "nothing there".

use std::{collections::BTreeMap, path::Path};

use gwt_core::timestamp::UtcTimestamp;
use gwt_github::SpecOpsError;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::cli::{json_envelope, pm::ambient_session_id, CliEnv, CliParseError};

const OPERATION: &str = "pm.round";

/// The longest text one field keeps. The whole stands behind its operation.
const TEXT_CHARS: usize = 1_200;
/// After how many minutes without a sign of life an agent counts as quiet.
const QUIET_MINUTES: i64 = 5;
/// The most rows one list names in a round.
const MAX_ROWS: usize = 60;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Round {
    /// Everything again, and not only what changed since the last round.
    #[serde(default)]
    full: bool,
}

pub(in crate::cli) fn parse(params: &Map<String, Value>) -> Result<Round, CliParseError> {
    serde_json::from_value(Value::Object(params.clone()))
        .map_err(|error| CliParseError::InvalidJson(format!("{OPERATION}: {error}")))
}

/// What the last round of one conversation was told.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Told {
    #[serde(default)]
    session: String,
    #[serde(default)]
    at: Option<UtcTimestamp>,
    #[serde(default)]
    parts: BTreeMap<String, Value>,
}

struct Part {
    name: &'static str,
    operation: &'static str,
    params: fn(&Told) -> Value,
    keep: fn(Value, &Told) -> Value,
}

const NOTHING: fn(&Told) -> Value = |_| json!({});

const PARTS: [Part; 9] = [
    Part {
        name: "project_manager",
        operation: "pm.status",
        params: NOTHING,
        keep: |status, _| fields(&status, &["paused", "worktree_freshness", "current_status"]),
    },
    Part {
        name: "scheduler",
        operation: "scheduler.status",
        params: NOTHING,
        keep: |status, _| scheduler(&status, &ambient_session_id().unwrap_or_default()),
    },
    Part {
        name: "agents",
        operation: "pane.health",
        params: NOTHING,
        keep: |health, _| {
            rows(&health["panes"], |pane| {
                let quiet = pane["classification"] == "healthy"
                    && pane["recommended_action"].as_str().unwrap_or("none") == "none";
                (!quiet).then(|| fields(pane, &AGENT_FIELDS))
            })
        },
    },
    Part {
        name: "board",
        operation: "board.show",
        params: |_| json!({ "all": true }),
        keep: |shown, told| {
            rows(&shown["board"]["entries"], |entry| {
                // Shown whole: the read counts as the PM's for every entry.
                later(&entry["updated_at"], told.at).then(|| whole(entry, &BOARD_FIELDS))
            })
        },
    },
    Part {
        name: "decisions",
        operation: "decision.list",
        params: NOTHING,
        keep: |listed, _| decisions(&listed),
    },
    Part {
        name: "errors",
        operation: "errors.list",
        params: |told| match told.at {
            Some(at) => json!({ "since": at.to_rfc3339() }),
            None => json!({}),
        },
        keep: |listed, _| {
            rows(&listed["errors"], |error| {
                Some(fields(
                    error,
                    &["id", "recorded_at", "kind", "message", "target"],
                ))
            })
        },
    },
    Part {
        name: "concerns",
        operation: "concern.list",
        params: NOTHING,
        keep: |listed, _| {
            rows(&listed["concerns"], |concern| {
                matches!(concern["state"].as_str(), Some("open" | "fix_landed"))
                    .then(|| fields(concern, &CONCERN_FIELDS))
            })
        },
    },
    Part {
        name: "requests",
        operation: "pm.request_tasks.read",
        params: NOTHING,
        keep: |read, _| fields(&read, &["state", "revision", "counts"]),
    },
    Part {
        name: "pull_requests",
        operation: "pr.list",
        params: NOTHING,
        keep: |listed, _| pull_requests(&listed),
    },
];

/// The parts that hold only what came since the last round.
const ONLY_NEWS: [&str; 2] = ["board", "errors"];
const AGENT_FIELDS: [&str; 6] = [
    "id",
    "session_id",
    "classification",
    "reason_code",
    "recommended_action",
    "prompt_kind",
];
const BOARD_FIELDS: [&str; 9] = [
    "id",
    "kind",
    "author_kind",
    "author",
    "title",
    "body",
    "related_owners",
    "origin_session_id",
    "updated_at",
];
const CONCERN_FIELDS: [&str; 7] = [
    "id",
    "summary",
    "state",
    "owner_issues",
    "symptom_measurement",
    "stagnant_cycles",
    "escalation_due",
];
/// What the scheduler says of the whole project. Tokens and saved orders belong
/// to a change, which reads them fresh itself.
const SCHEDULER_FIELDS: [&str; 21] = [
    "source",
    "enabled",
    "autonomous_mode",
    "has_launch_profile",
    "max_active",
    "occupied_slot_count",
    "queue",
    "active_launches",
    "assignment_waits",
    "needs_human",
    "urgent_waiting_for_pm",
    "person_stops",
    "provider_quota_holds",
    "update_drain",
    "host_update_drain",
    "incident",
    "agent_blackout",
    "stall_reason",
    "queued_under_other_names",
    "queued_elsewhere",
    "last_error",
];
/// What makes a row of the scheduler more than one that waits its turn.
const ROW_SIGNALS: [&str; 15] = [
    "stuck",
    "steering",
    "waiting",
    "criteria_change",
    "needs_human_reason",
    "needs_human_kind",
    "error_message",
    "retry_not_before",
    "retry_hold_reason",
    "blocked_by_owner",
    "interrupted_for",
    "idle_kind",
    "idle_since",
    "completion_reason",
    "exclusion_reason",
];
const PULL_REQUEST_FIELDS: [&str; 16] = [
    "number",
    "title",
    "owner_issue",
    "owner_issue_closed",
    "is_draft",
    "lifecycle",
    "ci_status",
    "stale",
    "unresolved_review_threads",
    "ready_to_promote_blocker",
    "blocker",
    "default_action",
    "default_action_executable",
    "default_action_operation",
    "fallback",
    "escalation_due",
];

fn is_nothing(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Array(rows) => rows.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        _ => false,
    }
}

/// A long text loses its end, and says so.
fn short(value: &Value) -> Value {
    match value {
        Value::String(text) => match text.char_indices().nth(TEXT_CHARS) {
            Some((end, _)) => format!("{}… (cut)", &text[..end]).into(),
            None => value.clone(),
        },
        Value::Array(rows) => rows.iter().map(short).collect(),
        Value::Object(fields) => fields
            .iter()
            .map(|(key, value)| (key.clone(), short(value)))
            .collect::<Map<_, _>>()
            .into(),
        _ => value.clone(),
    }
}

fn fields(row: &Value, names: &[&str]) -> Value {
    short(&whole(row, names))
}

fn whole(row: &Value, names: &[&str]) -> Value {
    names
        .iter()
        .filter(|name| !is_nothing(&row[**name]))
        .map(|name| ((*name).to_owned(), row[*name].clone()))
        .collect::<Map<_, _>>()
        .into()
}

fn rows(list: &Value, keep: impl Fn(&Value) -> Option<Value>) -> Value {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(keep)
        .collect()
}

fn later(at: &Value, than: Option<UtcTimestamp>) -> bool {
    let Some(than) = than else { return true };
    at.as_str()
        .and_then(|at| UtcTimestamp::parse_from_rfc3339(at).ok())
        .is_none_or(|at| at > than)
}

/// A running agent that showed no sign of life for a while. The moment itself
/// stays the same while it is quiet, so a round names it once.
fn is_quiet(last_activity: &Value) -> bool {
    last_activity
        .as_str()
        .and_then(|at| UtcTimestamp::parse_from_rfc3339(at).ok())
        .is_some_and(|at| (UtcTimestamp::now() - at).whole_minutes() >= QUIET_MINUTES)
}

fn scheduler(status: &Value, own_session: &str) -> Value {
    let mut kept = fields(status, &SCHEDULER_FIELDS);
    // What was saved can differ from what runs, and only the saved one is set.
    kept["saved_config"] = fields(&status["saved_config"], &["enabled", "autonomous_mode"]);
    // A row that runs, failed or has a signal is told with its reason. Of the
    // others, which are many, a round names the numbers by state.
    let needs_a_look = |row: &Value| {
        matches!(
            row["state"].as_str(),
            Some(
                "launching"
                    | "launched"
                    | "launch_failed"
                    | "agent_failed"
                    | "needs_human"
                    | "awaiting_measurement"
                    | "awaiting_verification"
            )
        ) || ["stuck", "steering", "criteria_change", "error_message"]
            .iter()
            .any(|signal| !is_nothing(&row[*signal]))
    };
    let worth_a_look = rows(&status["inbox"], |row| {
        needs_a_look(row).then(|| {
            let mut kept = fields(row, &ROW_SIGNALS);
            kept["issue_number"] = row["issue_number"].clone();
            kept["state"] = row["state"].clone();
            if row["state"] == "launched" && is_quiet(&row["last_activity_at"]) {
                kept["quiet_since"] = row["last_activity_at"].clone();
            }
            kept
        })
    });
    if !is_nothing(&worth_a_look) {
        kept["rows"] = worth_a_look;
    }
    let mut others = BTreeMap::<&str, Vec<&Value>>::new();
    for row in status["inbox"].as_array().into_iter().flatten() {
        // The queue names the queued ones in their order.
        if let Some(state) = row["state"].as_str().filter(|state| *state != "queued") {
            if !needs_a_look(row) {
                others.entry(state).or_default().push(&row["issue_number"]);
            }
        }
    }
    if !others.is_empty() {
        kept["other_issues"] = json!(others);
    }
    if status["session_row_mismatch"]["consistent"] == false {
        kept["session_row_mismatch"] = short(&status["session_row_mismatch"]);
    }
    // A session more than gwt tracks is an orphan: no row of its own names it.
    // The PM's own session is no agent.
    let sessions = status["active_sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|session| session["session_id"] != own_session)
        .count() as u64;
    if let Some(tracked) = status["gui_status"]["active_count"].as_u64() {
        if sessions > tracked {
            kept["session_gap"] = json!({ "sessions": sessions, "tracked": tracked });
        }
    }
    // Delivered work that waits for the PM's judgment of its criteria.
    let autonomous = rows(&status["gui_status"]["autonomous_issues"], |row| {
        let text = row.to_string();
        (text.contains("issue.settle") || !is_nothing(&row["awaiting_review"])).then(|| short(row))
    });
    if !is_nothing(&autonomous) {
        kept["to_settle"] = autonomous;
    }
    kept
}

/// Open decisions: the PM's own whole, and of the user's only that they wait.
fn decisions(listed: &Value) -> Value {
    let mut kept = fields(listed, &["not_recorded", "audit_findings"]);
    let open = rows(&listed["decisions"], |decision| {
        let for_the_user = matches!(decision["kind"].as_str(), Some("product" | "scope"));
        let mut row = if for_the_user {
            fields(
                decision,
                &[
                    "id",
                    "kind",
                    "issue",
                    "target",
                    "asked_days_ago",
                    "premise_gone",
                ],
            )
        } else {
            short(decision)
        };
        row["id"] = decision["id"].clone();
        Some(row)
    });
    if !is_nothing(&open) {
        kept["open"] = open;
    }
    kept
}

fn pull_requests(listed: &Value) -> Value {
    let mut kept = fields(listed, &["unlanded_branches"]);
    if listed["source"] == "stale-cache" {
        kept["as_of"] = listed["fetched_at"].clone();
    }
    let open = rows(&listed["pull_requests"], |row| {
        Some(fields(row, &PULL_REQUEST_FIELDS))
    });
    if !is_nothing(&open) {
        kept["open"] = open;
    }
    kept
}

/// What names a row of a list, so that a change of it is told as one row.
fn row_id(row: &Value) -> Option<String> {
    if row.is_u64() || row.is_string() {
        return Some(row.to_string());
    }
    ["number", "issue_number", "id", "branch"]
        .iter()
        .map(|name| &row[*name])
        .find(|id| id.is_u64() || id.is_string())
        .map(Value::to_string)
}

/// What is new in `now`, or nothing. Lists of rows that have a name lose the
/// rows that stayed the same, and name the ones that went.
fn difference(before: &Value, now: &Value) -> Option<Value> {
    if before == now {
        return None;
    }
    match (before, now) {
        (Value::Object(before), Value::Object(now)) => {
            let mut changed: Map<String, Value> = now
                .iter()
                .filter_map(|(key, value)| {
                    let change = match before.get(key) {
                        Some(before) => difference(before, value)?,
                        None => value.clone(),
                    };
                    Some((key.clone(), change))
                })
                .collect();
            let gone: Vec<_> = before
                .keys()
                .filter(|key| !now.contains_key(*key))
                .collect();
            if !gone.is_empty() {
                changed.insert("no_longer".into(), json!(gone));
            }
            Some(changed.into())
        }
        (Value::Array(before), Value::Array(now)) => {
            let named = |rows: &[Value]| -> Option<BTreeMap<String, Value>> {
                let named: BTreeMap<_, _> = rows
                    .iter()
                    .map(|row| row_id(row).map(|id| (id, row.clone())))
                    .collect::<Option<_>>()?;
                (named.len() == rows.len()).then_some(named)
            };
            let (Some(before), Some(named_now)) = (named(before), named(now)) else {
                return Some(now.clone().into());
            };
            let changed: Vec<_> = now
                .iter()
                .filter(|row| {
                    row_id(row).and_then(|id| before.get(&id).cloned()).as_ref() != Some(row)
                })
                .collect();
            let gone: Vec<Value> = before
                .keys()
                .filter(|id| !named_now.contains_key(*id))
                .filter_map(|id| serde_json::from_str(id).ok())
                .collect();
            if changed.is_empty() && gone.is_empty() {
                // Only the order is another, and then the order is the news.
                return Some(now.clone().into());
            }
            Some(json!({ "changed": changed, "gone": gone }))
        }
        _ => Some(now.clone()),
    }
}

/// No list floods a round. What is left out is counted.
fn bounded(value: Value) -> Value {
    match value {
        Value::Array(mut rows) if rows.len() > MAX_ROWS && rows[0].is_object() => {
            let more = rows.len() - MAX_ROWS;
            rows.truncate(MAX_ROWS);
            rows.push(json!({ "more_rows": more }));
            rows.into()
        }
        Value::Object(fields) => fields
            .into_iter()
            .map(|(key, value)| (key, bounded(value)))
            .collect::<Map<_, _>>()
            .into(),
        other => other,
    }
}

fn told_path(repo: &Path) -> std::path::PathBuf {
    gwt_core::paths::gwt_project_dir_for_repo_path(repo).join("project-state/pm-round.json")
}

/// One part, read by the operation it always had.
fn read<E: CliEnv>(env: &mut E, part: &Part, told: &Told) -> Result<Value, String> {
    let input = json!({
        "schema_version": 1,
        "operation": part.operation,
        "params": (part.params)(told),
    });
    let mut answer = Vec::new();
    json_envelope::dispatch_input(env, "gwtd", &input.to_string(), Some(&mut answer));
    let answer: Value = serde_json::from_slice(&answer).map_err(|error| error.to_string())?;
    if answer["ok"] != true {
        let error = answer["error"]
            .as_str()
            .or_else(|| answer["data"]["error"]["message"].as_str())
            .unwrap_or("it gave no reason");
        return Err(error.to_owned());
    }
    Ok((part.keep)(answer["data"].clone(), told))
}

pub(super) fn run<E: CliEnv>(
    env: &mut E,
    round: Round,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let repo = env.repo_path().to_path_buf();
    if !super::caller_is_registered_pm(&repo) {
        return Err(SpecOpsError::Validation(format!(
            "{OPERATION} requires this project's registered PM"
        )));
    }
    let now = UtcTimestamp::now();
    let session = ambient_session_id().unwrap_or_default();
    let path = told_path(&repo);
    let told: Told = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        // A conversation that was told nothing yet hears everything.
        .filter(|told: &Told| !round.full && told.session == session)
        .unwrap_or_default();

    let mut next = Told {
        session,
        at: Some(now),
        parts: BTreeMap::new(),
    };
    let mut answer = Map::new();
    let (mut unchanged, mut empty, mut unread) = (Vec::new(), Vec::new(), Map::new());
    for part in &PARTS {
        match read(env, part, &told) {
            Ok(value) => {
                let only_news = ONLY_NEWS.contains(&part.name);
                let news = match told.parts.get(part.name).filter(|_| !only_news) {
                    Some(before) => difference(before, &value),
                    None => (!is_nothing(&value)).then(|| value.clone()),
                };
                match news {
                    Some(news) => {
                        let news = if part.name == "board" {
                            news
                        } else {
                            bounded(news)
                        };
                        answer.insert(part.name.into(), news);
                    }
                    None if is_nothing(&value) => empty.push(part.name),
                    None => unchanged.push(part.name),
                }
                next.parts.insert(part.name.into(), value);
            }
            Err(error) => {
                if ONLY_NEWS.contains(&part.name) {
                    // What came meanwhile is told once it can be read.
                    next.at = told.at;
                }
                unread.insert(part.name.into(), error.into());
            }
        }
    }
    answer.insert("since".into(), json!(told.at.map(|at| at.to_rfc3339())));
    answer.insert("unchanged".into(), json!(unchanged));
    answer.insert("empty".into(), json!(empty));
    if !unread.is_empty() {
        answer.insert("could_not_read".into(), unread.into());
    }
    let saved = serde_json::to_vec(&next)
        .map_err(std::io::Error::other)
        .and_then(|bytes| {
            if let Some(folder) = path.parent() {
                std::fs::create_dir_all(folder)?;
            }
            gwt_core::atomic_file::write_atomic(&path, &bytes)
        });
    if let Err(error) = saved {
        // The next round then says more than it has to, never less.
        tracing::warn!(%error, "what this round told the PM could not be saved");
    }
    out.push_str(&Value::Object(answer).to_string());
    out.push('\n');
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_later_round_names_only_what_differs() {
        let before = json!({"enabled": true, "incident": {"id": 1},
            "rows": [{"issue_number": 4, "state": "launched"}, {"issue_number": 5, "state": "launched"},
                {"issue_number": 6, "state": "failed"}]});
        assert_eq!(difference(&before, &before), None);
        let now = json!({"enabled": true,
            "rows": [{"issue_number": 5, "state": "failed"}, {"issue_number": 6, "state": "failed"},
                {"issue_number": 7, "state": "launched"}]});
        assert_eq!(
            difference(&before, &now).unwrap(),
            json!({"no_longer": ["incident"], "rows": {"gone": [4],
                "changed": [{"issue_number": 5, "state": "failed"},
                    {"issue_number": 7, "state": "launched"}]}})
        );
        assert_eq!(
            difference(&json!([4, 5]), &json!([5, 6])),
            Some(json!({"changed": [6], "gone": [4]}))
        );
        // Without a name of its own, a row cannot be told apart: all of them.
        assert_eq!(
            difference(&json!([{"a": 1}, {"a": 2}]), &json!([{"a": 1}])),
            Some(json!([{"a": 1}]))
        );
    }

    #[test]
    fn a_round_names_the_rows_that_need_a_look() {
        let long_ago = "2026-01-01T00:00:00Z";
        let status = json!({
        "enabled": true, "last_error": null, "saved_config": {"token": "t", "enabled": false},
        "active_sessions": [{"session_id": "pm"}, {"session_id": "a"}, {"session_id": "b"},
            {"session_id": "c"}],
        "gui_status": {"active_count": 2, "autonomous_issues": []},
        "inbox": [
            {"issue_number": 1, "state": "queued", "body": "long"},
            {"issue_number": 2, "state": "queued", "stuck": {"reason": "r"}},
            {"issue_number": 3, "state": "launched", "last_activity_at": long_ago},
            {"issue_number": 4, "state": "launched",
                "last_activity_at": UtcTimestamp::now().to_rfc3339()},
            {"issue_number": 5, "state": "agent_failed", "error_message": "no"},
            {"issue_number": 6, "state": "not_ready", "exclusion_reason": "no criteria"},
        ]});
        assert_eq!(
            scheduler(&status, "pm"),
            json!({"enabled": true, "saved_config": {"enabled": false}, "other_issues": {"not_ready": [6]}, "session_gap": {"sessions": 3, "tracked": 2},
            "rows": [
                {"issue_number": 2, "state": "queued", "stuck": {"reason": "r"}},
                {"issue_number": 3, "state": "launched", "quiet_since": long_ago},
                {"issue_number": 4, "state": "launched"},
                {"issue_number": 5, "state": "agent_failed", "error_message": "no"},
            ]})
        );
    }

    /// A question for the user stays theirs: the PM hears only that it waits.
    #[test]
    fn a_round_names_the_users_questions_without_their_words() {
        let kept = decisions(&json!({"decisions": [
            {"id": "a", "kind": "product", "question": "Which color?", "issue": 3},
            {"id": "b", "kind": "other", "question": "Which order?"},
        ]}));
        assert_eq!(
            kept["open"],
            json!([{"id": "a", "kind": "product", "issue": 3},
                {"id": "b", "kind": "other", "question": "Which order?"}])
        );
    }

    #[test]
    fn no_text_and_no_list_floods_a_round() {
        let cut = short(&json!("あ".repeat(TEXT_CHARS + 5)));
        assert!(cut.as_str().unwrap().ends_with("… (cut)"));
        let rows = bounded(json!({ "rows": vec![json!({"n": 1}); MAX_ROWS + 7] }));
        assert_eq!(rows["rows"].as_array().unwrap().len(), MAX_ROWS + 1);
        assert_eq!(rows["rows"][MAX_ROWS], json!({"more_rows": 7}));
    }
}
