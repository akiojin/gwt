//! Machine-local user instructions, also the source of their paired Q&A reports.

use std::{
    fs,
    fs::OpenOptions,
    io,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use crate::timestamp::UtcTimestamp;
use fs2::FileExt;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::{user_rule::Rule, GwtError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserInstructionKind {
    Standing,
    OneOff,
    Question,
}

/// Capture fields supplied with the PM's Q&A post. Summary and answer come
/// from the report's question/body, so the two views cannot disagree.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct UserInstructionInput {
    pub original: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub answer: String,
    pub actions: Vec<String>,
    pub issue_numbers: Vec<u64>,
    pub kind: UserInstructionKind,
    #[serde(default)]
    pub supersedes: Vec<String>,
    #[serde(default)]
    pub authorizations: Vec<crate::pm_authorization::OperationIntent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserInstruction {
    pub id: String,
    pub created_at: UtcTimestamp,
    pub original: String,
    pub summary: String,
    pub answer: String,
    pub actions: Vec<String>,
    pub issue_numbers: Vec<u64>,
    pub kind: UserInstructionKind,
    pub superseded_by: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authorizations: Vec<crate::pm_authorization::OperationScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authority: Option<InstructionAuthority>,
    /// What AI may do, when the user approved it as a rule (FR-3431-R9). Only
    /// the user's own press writes, changes or ends one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<Rule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionAuthority {
    pub session_id: String,
    pub turn_id: String,
    pub prompt_sha256: String,
}

pub fn instructions_path(repo_path: &Path) -> PathBuf {
    crate::paths::gwt_project_dir_for_repo_path(repo_path)
        .join("project-state/user-instructions.json")
}

/// What the user set for the PM of every project, apart from the projects' own.
pub fn every_project_path() -> PathBuf {
    crate::paths::gwt_home().join("machine-state/user-instructions.json")
}

/// Readers see either complete snapshot and do not block the prompt hook.
pub fn load(repo_path: &Path) -> Result<Vec<UserInstruction>> {
    load_from(&instructions_path(repo_path))
}

pub fn load_from(path: &Path) -> Result<Vec<UserInstruction>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid user instruction store: {error}"),
            )
            .into()
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound && !is_missing(path) => {
            Ok(Vec::new())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the record that held the user's rules is missing",
        )
        .into()),
        Err(error) => Err(error.into()),
    }
}

/// There while the record beside it holds a rule in use, so that a record that
/// went missing is not taken for one that never was.
fn holds_rules(path: &Path) -> PathBuf {
    path.with_extension("holds-rules")
}

/// The record held rules, and its file is not there any more.
pub fn is_missing(path: &Path) -> bool {
    holds_rules(path).exists() && !path.exists()
}

fn no_rules_held(path: &Path) -> io::Result<()> {
    match fs::remove_file(holds_rules(path)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// A single publication saves the instruction, its Q&A report source and all
/// explicit supersession links. The separate lock survives snapshot replacement.
pub fn record(repo_path: &Path, input: UserInstructionInput) -> Result<UserInstruction> {
    record_inner(&instructions_path(repo_path), input, Written::ByPm(None))
}

/// The caller must first match the original against the captured human prompt.
/// Ordinary PM-authored records never become mutation authority implicitly.
pub fn record_from_prompt(
    repo_path: &Path,
    input: UserInstructionInput,
    session_id: &str,
    turn_id: &str,
) -> Result<UserInstruction> {
    if session_id.trim().is_empty() || turn_id.trim().is_empty() {
        return Err(GwtError::Config(
            "human prompt provenance is required".into(),
        ));
    }
    let authority = InstructionAuthority {
        session_id: session_id.into(),
        turn_id: turn_id.into(),
        prompt_sha256: crate::pm_authorization::digest(input.original.as_bytes()),
    };
    record_inner(
        &instructions_path(repo_path),
        input,
        Written::ByPm(Some(authority)),
    )
}

/// Keep a rule the user approved, instead of `replaces` when it is there.
pub(crate) fn record_rule(
    path: &Path,
    rule: &Rule,
    original: &str,
    answer: &str,
    replaces: Option<&str>,
) -> Result<UserInstruction> {
    if let Some(id) = replaces {
        find_active(path, id)?;
    }
    record_inner(
        path,
        UserInstructionInput {
            original: original.into(),
            summary: rule.summary(),
            answer: answer.into(),
            actions: Vec::new(),
            issue_numbers: Vec::new(),
            kind: UserInstructionKind::Standing,
            supersedes: replaces.into_iter().map(str::to_owned).collect(),
            authorizations: Vec::new(),
        },
        Written::ByUser(Some(rule)),
    )
}

/// The longest instruction the settings take. The PM gets it whole.
pub const LONGEST_ADDED: usize = 1000;
pub(crate) const ADDED: &str = "Added in the settings.";

impl UserInstruction {
    pub fn is_active_standing(&self) -> bool {
        self.kind == UserInstructionKind::Standing && self.superseded_by.is_none()
    }

    /// The user wrote it in the settings, not in a conversation with the PM.
    pub fn is_added_in_settings(&self) -> bool {
        self.authority.is_none() && self.answer == ADDED
    }
}

/// Keep what the user wrote in the settings as a standing instruction. It
/// carries no authority: it never approves an operation or starts an Issue.
pub fn add_standing(path: &Path, text: &str) -> Result<UserInstruction> {
    let text = text.trim();
    if text.is_empty() {
        return Err(GwtError::Config("Write the instruction first.".into()));
    }
    if text.chars().count() > LONGEST_ADDED {
        return Err(GwtError::Config(format!(
            "An instruction can have up to {LONGEST_ADDED} characters."
        )));
    }
    let kept = redact(text);
    if let Some(same) = load_from(path)?
        .into_iter()
        .find(|entry| entry.is_active_standing() && entry.summary == kept)
    {
        return Ok(same);
    }
    record_inner(
        path,
        UserInstructionInput {
            original: text.into(),
            summary: text.into(),
            answer: ADDED.into(),
            actions: Vec::new(),
            issue_numbers: Vec::new(),
            kind: UserInstructionKind::Standing,
            supersedes: Vec::new(),
            authorizations: Vec::new(),
        },
        Written::ByUser(None),
    )
}

fn find_active(path: &Path, id: &str) -> Result<UserInstruction> {
    load_from(path)?
        .into_iter()
        .find(|entry| entry.id == id && entry.is_active_standing())
        .ok_or_else(|| GwtError::Config("This instruction is not in use any more.".into()))
}

/// End a standing instruction. Nothing is deleted: the withdrawal is a record
/// of its own, and the instruction stays as superseded by it.
pub fn withdraw_standing(path: &Path, id: &str) -> Result<()> {
    let summary = find_active(path, id)?.summary;
    record_inner(
        path,
        UserInstructionInput {
            original: format!("Withdrawn in the settings: {summary}"),
            summary: format!("Withdrawn: {summary}"),
            answer: "This standing instruction no longer applies.".into(),
            actions: Vec::new(),
            issue_numbers: Vec::new(),
            kind: UserInstructionKind::OneOff,
            supersedes: vec![id.into()],
            authorizations: Vec::new(),
        },
        Written::ByUser(None),
    )
    .map(drop)
}

/// Put a record that cannot be read beside a new, empty one, on the user's own
/// press. Nothing is deleted. The answer is where the old one is now, unless it
/// is missing.
pub fn start_anew(path: &Path) -> Result<Option<PathBuf>> {
    let _lock = locked(path)?;
    if load_from(path).is_ok() {
        return Err(GwtError::Config(
            "The record can be read again, so it stays as it is.".into(),
        ));
    }
    if is_missing(path) {
        no_rules_held(path)?;
        return Ok(None);
    }
    // The time leads the name, so the newest is the last.
    let kept = path.with_extension(format!(
        "{UNREADABLE}{:020}-{}.json",
        UtcTimestamp::now().timestamp_millis(),
        uuid::Uuid::new_v4().simple()
    ));
    fs::rename(path, &kept)?;
    no_rules_held(path)?;
    Ok(Some(kept))
}

const UNREADABLE: &str = "unreadable-";

/// The record that [`start_anew`] put aside last, while its file is there.
/// Nothing in it is in use.
pub fn put_aside(path: &Path) -> Option<PathBuf> {
    let stem = format!("{}.{UNREADABLE}", path.file_stem()?.to_str()?);
    fs::read_dir(path.parent()?)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|file| {
            file.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(&stem) && name.ends_with(".json"))
        })
        .max()
}

fn locked(path: &Path) -> Result<fs::File> {
    fs::create_dir_all(path.parent().expect("instruction store parent"))?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path.with_extension("lock"))?;
    lock.lock_exclusive()?;
    Ok(lock)
}

/// Whose act a record is.
enum Written<'a> {
    /// The PM wrote down what it was told, with the message it came from.
    ByPm(Option<InstructionAuthority>),
    /// The user pressed it on a gwt screen.
    ByUser(Option<&'a Rule>),
}

fn record_inner(
    path: &Path,
    input: UserInstructionInput,
    written: Written<'_>,
) -> Result<UserInstruction> {
    let by_user = matches!(written, Written::ByUser(_));
    let (authority, rule) = match written {
        Written::ByPm(authority) => (authority, None),
        Written::ByUser(rule) => (None, rule.cloned()),
    };
    if !input.authorizations.is_empty()
        && (authority.is_none() || input.kind == UserInstructionKind::Question)
    {
        return Err(GwtError::Config(
            "scoped authorization requires a recorded human instruction".into(),
        ));
    }
    let authorizations = input
        .authorizations
        .iter()
        .map(crate::pm_authorization::OperationIntent::scope)
        .collect::<std::io::Result<Vec<_>>>()?;
    if [&input.original, &input.summary, &input.answer]
        .iter()
        .any(|value| value.trim().is_empty())
    {
        return Err(GwtError::Config(
            "user instruction original, summary and answer must be nonempty".into(),
        ));
    }
    let _lock = locked(path)?;
    let mut records = load_from(path)?;
    if let Some(authority) = &authority {
        if let Some(previous) = records.iter().find(|entry| {
            entry.authority.as_ref().is_some_and(|recorded| {
                recorded.session_id == authority.session_id && recorded.turn_id == authority.turn_id
            })
        }) {
            if previous.authority.as_ref() != Some(authority)
                || previous.kind != input.kind
                || previous.summary != redact(&input.summary)
                || previous.answer != redact(&input.answer)
                || previous.authorizations.len() != authorizations.len()
                || !previous
                    .authorizations
                    .iter()
                    .all(|scope| authorizations.contains(scope))
            {
                return Err(GwtError::Config(
                    "a human turn cannot change its captured instruction or authorization scope"
                        .into(),
                ));
            }
            return Ok(previous.clone());
        }
    }
    let saved = UserInstruction {
        id: uuid::Uuid::new_v4().to_string(),
        created_at: UtcTimestamp::now(),
        original: redact(&input.original),
        summary: redact(&input.summary),
        answer: redact(&input.answer),
        actions: input.actions.iter().map(|value| redact(value)).collect(),
        issue_numbers: input.issue_numbers,
        kind: input.kind,
        superseded_by: None,
        authorizations,
        authority,
        rule,
    };
    for id in input.supersedes {
        let previous = records
            .iter_mut()
            .find(|entry| entry.id == id)
            .filter(|entry| {
                entry.kind == UserInstructionKind::Standing && entry.superseded_by.is_none()
            })
            .ok_or_else(|| {
                GwtError::Config(format!(
                    "supersedes must name an active standing instruction of this project: {id}. \
                     The user withdraws the ones for every project in gwt's settings, under PM."
                ))
            })?;
        if previous.rule.is_some() && !by_user {
            return Err(GwtError::Config(format!(
                "{id} is a rule the user approved, and only the user changes or ends it. \
                 Propose the change with `pm.rule.propose`; the user answers it on a card."
            )));
        }
        previous.superseded_by = Some(saved.id.clone());
    }
    records.push(saved.clone());
    let bytes = serde_json::to_vec(&records)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let holds = records
        .iter()
        .any(|entry| entry.rule.is_some() && entry.is_active_standing());
    // The mark comes before the first rule and goes after the last one, so no
    // rule is ever without it.
    let marked = holds_rules(path).exists();
    if holds && !marked {
        crate::workspace_projection::write_atomic(&holds_rules(path), b"")?;
    }
    // The existing Work publisher syncs both the payload and its parent.
    let written = crate::workspace_projection::write_atomic(path, &bytes);
    if (written.is_ok() && !holds) || (written.is_err() && !marked) {
        if let Err(error) = no_rules_held(path) {
            tracing::warn!(%error, "the mark of the user's rules could not be taken away");
        }
    }
    written?;
    Ok(saved)
}

/// Compact durable instructions reloaded at startup and on every PM turn: the
/// project's own, those for every project, and what the user told the overall
/// PM, when `overall` names its store.
pub fn standing_context(repo_path: &Path, overall: Option<&Path>) -> Result<String> {
    standing_context_within(repo_path, overall, usize::MAX)
}

/// The same in at most `room` characters: first every instruction gets shorter,
/// then the oldest are left out. It says so, and where all of them are in full.
pub fn standing_context_within(
    repo_path: &Path,
    overall: Option<&Path>,
    room: usize,
) -> Result<String> {
    let mut own = load(repo_path)?;
    let mut everywhere = load_from(&every_project_path())?;
    if let Some(path) = overall {
        everywhere.extend(load_from(path)?);
    }
    // The rules reach the agents too, so they come apart from these.
    for list in [&mut own, &mut everywhere] {
        list.retain(|record| record.rule.is_none());
    }
    let ended = own
        .iter()
        .chain(&everywhere)
        .any(|record| record.superseded_by.is_some());
    let active = |records: Vec<UserInstruction>| -> Vec<UserInstruction> {
        let standing = UserInstruction::is_active_standing;
        records.into_iter().filter(standing).collect()
    };
    let (own, everywhere) = (active(own), active(everywhere));
    if own.is_empty() && everywhere.is_empty() && !ended {
        return Ok(String::new());
    }
    let mut stores = vec![instructions_path(repo_path)];
    if !everywhere.is_empty() {
        stores.push(every_project_path());
        stores.extend(overall.map(Path::to_path_buf));
    }
    let mut by_age: Vec<&UserInstruction> = own.iter().chain(&everywhere).collect();
    by_age.sort_by_key(|record| record.created_at);

    let text = |longest: usize, left_out: usize| {
        let gone: Vec<&str> = by_age[..left_out].iter().map(|r| r.id.as_str()).collect();
        let mut cut = false;
        let mut list = |records: &[UserInstruction]| -> Vec<String> {
            records
                .iter()
                .filter(|record| !gone.contains(&record.id.as_str()))
                .map(|record| {
                    let summary = record.summary.split_whitespace().collect::<Vec<_>>();
                    let summary = summary.join(" ");
                    // What came from a conversation is found whole in memory;
                    // what the settings took is not kept there.
                    let usual = if record.is_added_in_settings() {
                        LONGEST_ADDED
                    } else {
                        200
                    };
                    let length = summary.chars().count();
                    let room = usual.min(longest);
                    let shown = if length <= room {
                        summary
                    } else {
                        // Memory has the usual form whole, as said above it.
                        cut |= longest < usual;
                        // The end stays too: Japanese says "do not" there.
                        let end = room / 2;
                        let start: String = summary.chars().take(room - end).collect();
                        let end: String = summary.chars().skip(length - end).collect();
                        format!("{start} … {end}")
                    };
                    format!("- {}: {}", record.id, shown)
                })
                .collect()
        };
        let (own, everywhere) = (list(&own), list(&everywhere));
        let mut text = String::from("# Active user instructions\n\n");
        if by_age.is_empty() {
            text.push_str("None.");
        } else {
            text.push_str("Follow these standing instructions. Search memory for the full original and cite applicable instruction IDs in Reports.");
        }
        if cut || left_out > 0 {
            let places: Vec<String> = stores
                .iter()
                .map(|path| format!("`{}`", path.display()))
                .collect();
            text.push_str(&format!(
                " They are too many to stand here in full{}. Read them all before you go on, in {}: `kind` is `standing` and `superseded_by` is null.",
                match left_out {
                    0 => String::new(),
                    count => format!(", and the {count} oldest are not listed"),
                },
                places.join(" and "),
            ));
        }
        if ended && left_out == 0 {
            text.push_str(
                " An earlier standing instruction that is not listed here no longer applies.",
            );
        }
        if !own.is_empty() {
            text.push_str(&format!("\n\n{}", own.join("\n")));
        }
        if !everywhere.is_empty() {
            text.push_str(&format!(
                "\n\nFor every project. Only the user ends these, in gwt's settings; do not name them in `supersedes`.\n\n{}",
                everywhere.join("\n")
            ));
        }
        text
    };
    const SHORTEST: usize = 60;
    let fits = |text: &String| text.chars().count() <= room;
    Ok([usize::MAX, 150, 100, SHORTEST]
        .into_iter()
        .map(|longest| text(longest, 0))
        .chain((1..=by_age.len()).map(|left_out| text(SHORTEST, left_out)))
        .find(fits)
        .unwrap_or_else(|| text(SHORTEST, by_age.len())))
}

fn secret_assignment_regex() -> &'static Regex {
    static ASSIGNMENT: OnceLock<Regex> = OnceLock::new();
    ASSIGNMENT.get_or_init(|| Regex::new(
        r#"(?i)\b([a-z_]*(?:token|password|secret|api[_-]?key|authorization)[a-z_]*["']?\s*[:=]\s*)(?:"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|[^\s"',;]+)"#
    ).expect("secret assignment regex"))
}

/// Hide the secret values of a text that leaves gwt's own stores.
pub fn redact(value: &str) -> String {
    static TOKEN: OnceLock<Regex> = OnceLock::new();
    let token = TOKEN.get_or_init(|| {
        Regex::new(r"\b(?:sk-(?:proj-|ant-)?|github_pat_)[A-Za-z0-9_-]{16,}")
            .expect("API token regex")
    });
    // Redact complete quoted assignments before the line filter can consume
    // their key and leave a whitespace-separated suffix behind.
    let redacted = secret_assignment_regex().replace_all(value, "${1}***redacted***");
    let redacted = crate::process_console::redact_line(&redacted);
    token.replace_all(&redacted, "***redacted***").into_owned()
}

/// Remove secret values from JSON that leaves gwt's own stores.
pub fn redact_json(value: serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match value {
        Value::String(text) => Value::String(redact(&text)),
        Value::Array(values) => Value::Array(values.into_iter().map(redact_json).collect()),
        Value::Object(fields) => Value::Object(
            fields
                .into_iter()
                .map(|(key, value)| {
                    // Treat a JSON field as an assignment using the existing secret-key policy.
                    let public_security_status = matches!(
                        key.as_str(),
                        "secret_scanning" | "secret_scanning_push_protection"
                    ) && value.as_object().is_some_and(|setting| {
                        setting.len() == 1
                            && matches!(
                                setting.get("status").and_then(Value::as_str),
                                Some("enabled" | "disabled")
                            )
                    });
                    let value = if !public_security_status
                        && secret_assignment_regex().is_match(&format!("{key}=value"))
                    {
                        Value::String("***redacted***".into())
                    } else {
                        redact_json(value)
                    };
                    (key, value)
                })
                .collect(),
        ),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::ScopedGwtHome;

    #[test]
    fn authorization_audit_preserves_public_security_status_and_redacts_secret_values() {
        use crate::pm_authorization::{self as authority, Authorization, OperationIntent};
        use serde_json::{json, Value};
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let status = |state: &str| {
            json!({"security_and_analysis":{
            "secret_scanning":{"status":state},
            "secret_scanning_push_protection":{"status":state}
        },"token":"fixture-credential"})
        };
        let intent = OperationIntent {
            operation: "repository.settings.set".into(),
            params: json!({"security_and_analysis":status("enabled")["security_and_analysis"]}),
        };
        let approval = authority::record_approval(
            &repo,
            &intent,
            "Enable scanning",
            "Disable scanning",
            false,
        )
        .unwrap();
        let attempt = authority::authorize(
            &repo,
            &intent,
            &Authorization {
                approval_id: Some(approval.id),
                instruction_id: None,
            },
            None,
            status("disabled"),
        )
        .unwrap();
        attempt.finish(&repo, true, status("enabled")).unwrap();
        let raw = std::fs::read_to_string(authority::audit_path(&repo)).unwrap();
        assert!(!raw.contains("fixture-credential"));
        let completed: Value = serde_json::from_str(raw.lines().last().unwrap()).unwrap();
        for feature in ["secret_scanning", "secret_scanning_push_protection"] {
            assert_eq!(
                completed["before"]["security_and_analysis"][feature]["status"],
                "disabled"
            );
            assert_eq!(
                completed["after"]["security_and_analysis"][feature]["status"],
                "enabled"
            );
        }
    }

    fn request(original: &str) -> UserInstructionInput {
        UserInstructionInput {
            original: original.into(),
            summary: original.into(),
            answer: "日本語で報告します。".into(),
            actions: vec!["Issue #5342 の報告に適用".into()],
            issue_numbers: vec![5342],
            kind: UserInstructionKind::Standing,
            supersedes: vec![],
            authorizations: vec![],
        }
    }

    #[test]
    fn operation_instructions_require_human_provenance_and_exact_scope() {
        use crate::pm_authorization::{self, Authorization, OperationIntent};
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let intent = OperationIntent {
            operation: "update.settings.set".into(),
            params: serde_json::json!({"auto_apply_updates": true}),
        };
        let mut input = request("Enable automatic updates.");
        input.kind = UserInstructionKind::OneOff;
        input.authorizations = vec![intent.clone()];
        assert!(
            record(&repo, input.clone()).is_err(),
            "PM capture alone is not authority"
        );
        let saved = record_from_prompt(&repo, input, "pm-session", "human-turn").unwrap();
        let authorization = Authorization {
            instruction_id: Some(saved.id.clone()),
            approval_id: None,
        };
        let mut different = intent.clone();
        different.params["auto_apply_updates"] = false.into();
        assert!(pm_authorization::authorize(
            &repo,
            &different,
            &authorization,
            None,
            serde_json::Value::Null
        )
        .is_err());
        let attempt = pm_authorization::authorize(
            &repo,
            &intent,
            &authorization,
            None,
            serde_json::Value::Null,
        )
        .unwrap();
        attempt
            .finish(&repo, true, serde_json::json!({"auto_apply_updates":true}))
            .unwrap();
        assert!(
            pm_authorization::authorize(
                &repo,
                &intent,
                &authorization,
                None,
                serde_json::Value::Null
            )
            .is_err(),
            "one-off cannot be replayed"
        );
        let audit = std::fs::read_to_string(pm_authorization::audit_path(&repo)).unwrap();
        assert!(audit.contains(&saved.id));
        assert!(audit.contains("authorized") && audit.contains("succeeded"));
    }

    #[test]
    fn authorization_capture_is_idempotent_for_one_human_turn() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let mut input = request("Enable automatic updates.");
        input.kind = UserInstructionKind::OneOff;
        input.summary = "Enable automatic updates; token=summary-fixture".into();
        input.answer = "I will enable updates; token=answer-fixture".into();
        input.authorizations = vec![crate::pm_authorization::OperationIntent {
            operation: "update.settings.set".into(),
            params: serde_json::json!({"auto_apply_updates":true}),
        }];
        let first = record_from_prompt(&repo, input.clone(), "pm-session", "human-turn").unwrap();
        let retried = record_from_prompt(&repo, input.clone(), "pm-session", "human-turn").unwrap();
        assert_eq!(
            first.id, retried.id,
            "one human turn cannot mint another one-off instruction"
        );
        assert_eq!(load(&repo).unwrap().len(), 1);
        let before = fs::read(instructions_path(&repo)).unwrap();

        let mut changed = input.clone();
        changed.summary = format!("Changed {}", changed.summary);
        assert!(
            record_from_prompt(&repo, changed, "pm-session", "human-turn").is_err(),
            "a replay cannot silently replace the question summary"
        );
        let mut changed = input.clone();
        changed.answer = format!("Changed {}", changed.answer);
        assert!(
            record_from_prompt(&repo, changed, "pm-session", "human-turn").is_err(),
            "a replay cannot silently replace the answer"
        );

        let mut changed = input.clone();
        changed.authorizations[0].params["auto_apply_updates"] = false.into();
        assert!(record_from_prompt(&repo, changed, "pm-session", "human-turn").is_err());
        let mut changed = input.clone();
        changed.kind = UserInstructionKind::Standing;
        assert!(record_from_prompt(&repo, changed, "pm-session", "human-turn").is_err());
        input.original = "A different human prompt".into();
        assert!(record_from_prompt(&repo, input, "pm-session", "human-turn").is_err());
        assert_eq!(load(&repo).unwrap().len(), 1);
        assert_eq!(fs::read(instructions_path(&repo)).unwrap(), before);
    }

    #[test]
    fn legacy_approval_ids_stay_scoped_and_revocable() {
        use crate::pm_authorization::{self, Authorization, OperationIntent};
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let intent = OperationIntent {
            operation: "discussion.create".into(),
            params: serde_json::json!({"title":"Board", "body":"Content", "category":"General"}),
        };
        let one = pm_authorization::record_approval(
            &repo,
            &intent,
            "Create Board",
            "Close the discussion",
            false,
        )
        .unwrap();
        let authorization = Authorization {
            instruction_id: None,
            approval_id: Some(one.id),
        };
        let mut other = intent.clone();
        other.params["title"] = "Different".into();
        assert!(pm_authorization::authorize(
            &repo,
            &other,
            &authorization,
            None,
            serde_json::Value::Null
        )
        .is_err());
        pm_authorization::authorize(
            &repo,
            &intent,
            &authorization,
            None,
            serde_json::Value::Null,
        )
        .unwrap();
        assert!(pm_authorization::authorize(
            &repo,
            &intent,
            &authorization,
            None,
            serde_json::Value::Null
        )
        .is_err());
        let standing = pm_authorization::record_approval(
            &repo,
            &intent,
            "Manage Board",
            "Revoke permission",
            true,
        )
        .unwrap();
        let standing_id = Authorization {
            instruction_id: None,
            approval_id: Some(standing.id.clone()),
        };
        assert!(pm_authorization::authorize(
            &repo,
            &other,
            &standing_id,
            None,
            serde_json::Value::Null
        )
        .is_ok());
        pm_authorization::revoke(&repo, &standing.id).unwrap();
        assert!(pm_authorization::authorize(
            &repo,
            &other,
            &standing_id,
            None,
            serde_json::Value::Null
        )
        .is_err());
        assert!(pm_authorization::authorize(
            &home.path().join("other-repo"),
            &intent,
            &authorization,
            None,
            serde_json::Value::Null
        )
        .is_err());
    }

    #[test]
    fn a_cut_instruction_keeps_its_end_where_the_not_stands() {
        let home = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let rule = format!(
            "develop への取り込みは、{}私が言うまでしないでください",
            "検査が全部合格した物でも、".repeat(6)
        );
        add_standing(&instructions_path(&repo), &rule).unwrap();
        let full = standing_context(&repo, None).unwrap();
        assert!(full.contains(&rule), "{full}");
        let short = standing_context_within(&repo, None, 10).unwrap();
        assert!(short.contains("1 oldest are not listed"), "{short}");
        for index in 0..10 {
            add_standing(&instructions_path(&repo), &format!("{index} {rule}")).unwrap();
        }
        let short = standing_context_within(&repo, None, 1_600).unwrap();
        assert!(short.matches("しないでください").count() >= 8, "{short}");

        // What came from a conversation shows 200 characters at most.
        let long = format!("{}{rule}", "見回りの時は、".repeat(40));
        let instruction = record(&repo, request(&long)).unwrap();
        let full = standing_context(&repo, None).unwrap();
        let line = full.lines().find(|line| line.contains(&instruction.id));
        let line = line.unwrap();
        assert!(
            line.contains(" … ") && line.ends_with("しないでください"),
            "{line}"
        );
        assert!(!full.contains("too many"), "{full}");
    }

    #[test]
    fn records_reload_original_and_supersession_with_active_standing_context() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        assert!(load(&repo).unwrap().is_empty());
        let original = "報告は日本語で。\n\n判断の根拠も書いてください。";
        let first = record(&repo, request(original)).unwrap();
        assert_eq!(
            load(&repo).unwrap().as_slice(),
            std::slice::from_ref(&first)
        );
        assert_eq!(first.original, original);
        assert!(standing_context(&repo, None).unwrap().contains(&first.id));
        let mut next = request("以後は英語で報告してください。");
        next.supersedes.push(first.id.clone());
        let second = record(&repo, next).unwrap();
        let restored = load(&repo).unwrap();
        assert_eq!(restored[0].original, original);
        assert_eq!(
            restored[0].superseded_by.as_deref(),
            Some(second.id.as_str())
        );
        assert_eq!(restored[1], second);
        let context = standing_context(&repo, None).unwrap();
        assert!(context.contains(&second.id));
        assert!(!context.contains(&first.id));
        assert!(!repo.exists(), "records must remain machine-local");
    }

    /// settings-and-profiles FR-040.
    #[test]
    fn the_settings_add_and_withdraw_without_deleting_or_approving() {
        use crate::pm_authorization::{self, Authorization, OperationIntent};
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let (repo, other) = (home.path().join("repo"), home.path().join("other"));
        let (own, all) = (instructions_path(&repo), every_project_path());

        assert_eq!(standing_context(&repo, None).unwrap(), "");
        let here = add_standing(&own, "  Report in Japanese.\n").unwrap();
        assert_eq!(here.summary, "Report in Japanese.");
        assert_eq!(add_standing(&own, "Report in Japanese.").unwrap(), here);
        assert_eq!(load(&repo).unwrap().len(), 1, "the same words once");
        let long = format!("{}.", "word ".repeat(100).trim());
        let everywhere = add_standing(&all, &long).unwrap();
        let words = |root: &Path| standing_context(root, None).unwrap();
        assert!(words(&repo).contains(&here.summary) && words(&repo).contains(&long));
        assert!(!words(&other).contains(&here.summary) && words(&other).contains(&long));
        // What the overall PM was told reaches the projects when it is named.
        let told = record(&other, request("For all projects")).unwrap();
        assert!(!words(&repo).contains(&told.id));
        let shared = standing_context(&repo, Some(&instructions_path(&other))).unwrap();
        assert!(shared.contains(&told.id));

        // Neither an approval nor something a PM can end.
        let intent = OperationIntent {
            operation: "update.settings.set".into(),
            params: serde_json::json!({"auto_apply_updates": true}),
        };
        for id in [&here.id, &everywhere.id] {
            let authorization = Authorization {
                instruction_id: Some(id.clone()),
                approval_id: None,
            };
            assert!(pm_authorization::authorize(
                &repo,
                &intent,
                &authorization,
                None,
                serde_json::Value::Null
            )
            .is_err());
        }
        let mut newer = request("Something else");
        newer.supersedes.push(everywhere.id.clone());
        let refused = record(&repo, newer).unwrap_err().to_string();
        assert!(refused.contains("in gwt's settings"), "{refused}");

        withdraw_standing(&own, &here.id).unwrap();
        withdraw_standing(&all, &everywhere.id).unwrap();
        assert!(withdraw_standing(&own, &here.id).is_err(), "only once");
        assert!(words(&repo).starts_with("# Active user instructions\n\nNone. An earlier"));
        let kept = load(&repo).unwrap();
        assert_eq!(kept[0].original, "Report in Japanese.");
        assert_eq!(kept[0].superseded_by.as_ref(), Some(&kept[1].id));

        assert!(add_standing(&own, " ").is_err());
        assert!(add_standing(&own, &"あ".repeat(LONGEST_ADDED + 1)).is_err());
        std::fs::write(&all, b"broken").unwrap();
        assert!(add_standing(&all, "Keep what is there").is_err());
        assert!(withdraw_standing(&all, &everywhere.id).is_err());
        assert_eq!(std::fs::read(&all).unwrap(), b"broken");
        assert!(standing_context(&repo, None).is_err());
    }

    #[test]
    fn secrets_are_redacted_in_every_persisted_text_field() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let secret = "ghp_0123456789abcdefghijklmnop";
        let fine_grained = "github_pat_0123456789abcdefghijklmnop_0123456789";
        let mut input = request(&format!(
            "{secret} {fine_grained} password=\"correct horse battery staple\""
        ));
        input.answer = "OPENAI_API_KEY=sk-proj-0123456789abcdefghijklmnop".into();
        input.actions = vec![
            "Authorization: Bearer private-value".into(),
            "token=\"correct horse battery staple\"".into(),
            r#"{"Authorization": "Bearer fixtureCredentialValue0123456789"}"#.into(),
        ];
        let saved = record(&repo, input).unwrap();
        let raw = std::fs::read_to_string(instructions_path(&repo)).unwrap();
        for value in [
            secret,
            fine_grained,
            "sk-proj-0123456789abcdefghijklmnop",
            "private-value",
            "fixtureCredentialValue0123456789",
            "horse",
            "battery",
            "staple",
        ] {
            assert!(!raw.contains(value));
        }
        assert_eq!(load(&repo).unwrap(), [saved]);
    }

    #[test]
    fn instruction_and_qa_report_are_read_from_the_same_atomic_source() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let saved = record(&repo, request("報告は日本語で。")).unwrap();
        let reports = crate::pm_report::load_reports(&repo).unwrap();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].id, saved.id);
        assert_eq!(reports[0].body, saved.answer);
        assert_eq!(
            serde_json::to_value(&reports[0]).unwrap()["question"],
            saved.summary
        );
        assert_eq!(serde_json::to_value(&reports[0]).unwrap()["kind"], "qa");
        assert!(
            !crate::pm_report::reports_path(&repo).exists(),
            "Q&A must not require a second write"
        );
    }

    #[test]
    fn invalid_supersession_and_damaged_store_preserve_previous_bytes() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        record(&repo, request("日本語で報告")).unwrap();
        let path = instructions_path(&repo);
        let before = std::fs::read(&path).unwrap();
        let mut invalid = request("英語で報告");
        invalid.supersedes.push("unknown-id".into());
        assert!(record(&repo, invalid).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        std::fs::write(&path, b"broken").unwrap();
        assert!(load(&repo).is_err());
        assert!(record(&repo, request("preserve corruption")).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"broken");
    }
}
