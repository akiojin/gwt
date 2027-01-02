//! Repository-scoped PM instructions, legacy approvals and mutation audits.
//!
//! Issue #8083: the PM never stops for an operation permission. Without an
//! instruction or approval id an operation runs under the `autonomous` stage;
//! every run is audited, reported to Reports, and — for lasting changes — left
//! as a Decide card where the owner keeps or undoes it afterwards.
use crate::timestamp::UtcTimestamp;

use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// No generic command, credential, arbitrary-repository or destructive API grant.
pub const OPERATIONS: &[&str] = &[
    "discussion.create",
    "repository.required_checks.update",
    "update.settings.set",
    "actions.release_policy.add",
    "actions.release_policy.rollback",
    "actions.diagnostic.policy.add",
    "actions.diagnostic.policy.rollback",
    "pr.close",
    "worktree.gc_build_artifacts",
    "pm.message.send",
    "branch.restore_retained",
    "pr.reopen",
    "pr.review.submit",
    "pr.auto_merge.enable",
    "release.metadata.set",
    "repository.settings.set",
    "repository.branch_protection.update",
    "project.execution.choose",
];

/// Operations that need GitHub's repository-administration permission. The PM
/// carries out only the part the owner delegated (Issue #8617).
pub const ADMINISTRATION: &[&str] = &[
    "repository.required_checks.update",
    "repository.settings.set",
    "repository.branch_protection.update",
];

/// Screen actions the PM asks the running gwt to perform (Issue #7518). The
/// flag says whether the user must approve each exact run first. gwt's
/// `host_operations` table owns their parameters and handlers.
pub const HOST_OPERATIONS: &[(&str, bool)] = &[
    ("agent.backend.delete", true),
    ("agent.custom.delete", true),
    ("agent.tool.auto_update.set", true),
    ("agent.tool.maintain", true),
    ("container.change", true),
    ("pane.restart", true),
    ("pm.loop_interval.set", true),
    ("pm.theme.delete", true),
    ("project.base_branch.set", true),
    ("project.clone", true),
    ("project.container_use.set", true),
    ("project.environment_set.set", true),
    ("project.mark.set", true),
    ("settings.agent_resource.set", true),
    ("settings.autostart.set", true),
    ("settings.board_provider.set", true),
    ("settings.environment_set.create", false),
    ("settings.environment_set.default.set", true),
    ("settings.environment_set.delete", true),
    ("settings.machine.set", true),
    ("settings.notifications.set", true),
    ("settings.system.set", false),
    ("update.apply_when_idle", true),
    ("update.auto_apply.cancel", false),
    ("update.download", true),
    ("update.download.cancel", false),
    ("update.hours.set", true),
    ("usage.claude_account.set", true),
    ("usage.refresh", false),
];

/// Operations of gwtd itself that delete the PM's finished folders or branches.
/// Their caller settles what is deleted; the user approves that exact list
/// (gui-gwtd-operation-parity FR-025).
pub const CONFIRMED_DELETIONS: &[&str] = &["branch.prune_merged", "worktree.remove_merged"];

/// Whether an operation runs only after the user approved that exact run.
/// Neither autonomous authority, an instruction nor a stored approval replaces
/// it.
pub fn needs_confirmation(operation: &str) -> bool {
    CONFIRMED_DELETIONS.contains(&operation)
        || HOST_OPERATIONS
            .iter()
            .any(|(name, confirm)| *name == operation && *confirm)
}

fn is_supported(operation: &str) -> bool {
    OPERATIONS.contains(&operation)
        || CONFIRMED_DELETIONS.contains(&operation)
        || HOST_OPERATIONS.iter().any(|(name, _)| *name == operation)
}

/// Permission stage of an operation that ran without a human authority id.
pub const AUTONOMOUS: &str = "autonomous";

/// Why the same question is there a second time.
const ASKED_AGAIN: &str =
    "You approved this before, but the settings changed before it ran, so nothing was done.";
const DELETION_ASKED_AGAIN: &str =
    "You approved this before, but the list changed before it ran, so nothing was deleted.";

/// Permission stage of an operation the user approved on its Decide card.
pub const CONFIRMED: &str = "confirmation";

/// Operations whose autonomous runs leave a keep-or-undo Decide card.
/// Routine PR delivery stays gated by CI, reviewers and branch protection,
/// message relay and build-artifact cleanup have nothing to undo, and a
/// rollback is itself the undo of an earlier change.
pub fn needs_ratification(operation: &str) -> bool {
    is_supported(operation)
        && !matches!(
            operation,
            "pr.auto_merge.enable"
                | "pr.review.submit"
                | "pm.message.send"
                | "worktree.gc_build_artifacts"
                | "actions.release_policy.rollback"
                | "actions.diagnostic.policy.rollback"
                | "update.auto_apply.cancel"
                | "update.download.cancel"
                | "usage.refresh"
        )
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OperationIntent {
    pub operation: String,
    pub params: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct OperationScope {
    pub operation: String,
    pub params_sha256: String,
}

impl OperationIntent {
    pub fn scope(&self) -> io::Result<OperationScope> {
        if !is_supported(&self.operation) || !self.params.is_object() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsupported authorization scope; use a named PM operation and object params",
            ));
        }
        if self.params.as_object().is_some_and(|params| {
            params.keys().any(|key| {
                matches!(
                    key.as_str(),
                    "instruction_id" | "approval_id" | "project_root" | "repo" | "owner"
                )
            })
        }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "authorization scope must contain effect parameters only; repository is fixed",
            ));
        }
        Ok(OperationScope {
            operation: self.operation.clone(),
            params_sha256: digest(&serde_json::to_vec(&canonical_value(&self.params))?),
        })
    }
}

fn canonical_value(value: &Value) -> Value {
    match value {
        Value::Object(fields) => {
            let mut entries: Vec<_> = fields.iter().collect();
            entries.sort_unstable_by(|left, right| left.0.cmp(right.0));
            Value::Object(
                entries
                    .into_iter()
                    .map(|(key, value)| (key.clone(), canonical_value(value)))
                    .collect(),
            )
        }
        Value::Array(values) => Value::Array(values.iter().map(canonical_value).collect()),
        other => other.clone(),
    }
}

pub fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Authorization {
    pub instruction_id: Option<String>,
    pub approval_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Approval {
    pub id: String,
    pub scope: OperationScope,
    pub reason: String,
    pub rollback: String,
    pub standing: bool,
    pub revoked: bool,
    pub consumed: bool,
    pub created_at: UtcTimestamp,
}

#[derive(Default, Serialize, Deserialize)]
struct Store {
    approvals: Vec<Approval>,
    consumed_instructions: Vec<String>,
    #[serde(default)]
    project_choice_attempts: Vec<Attempt>,
    /// Decide cards whose approval already ran once.
    #[serde(default)]
    consumed_confirmations: Vec<String>,
    /// The settings each waiting Decide card showed as the current ones, as a
    /// digest by card.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    confirmed_settings: BTreeMap<String, String>,
}

fn store_path(repo: &Path) -> PathBuf {
    crate::pm_peer::project_dir(repo).join("project-state/pm-authorizations.json")
}

pub fn audit_path(repo: &Path) -> PathBuf {
    store_path(repo).with_file_name("pm-operation-audit.jsonl")
}

fn load(repo: &Path) -> io::Result<Store> {
    match fs::read(store_path(repo)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Store::default()),
        Err(error) => Err(error),
    }
}

fn lock_authorizations(repo: &Path) -> io::Result<fs::File> {
    let path = store_path(repo);
    fs::create_dir_all(path.parent().expect("authorization parent"))?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))?;
    lock.lock_exclusive()?;
    Ok(lock)
}

fn locked<T>(repo: &Path, action: impl FnOnce(&mut Store) -> io::Result<T>) -> io::Result<T> {
    let _lock = lock_authorizations(repo)?;
    let path = store_path(repo);
    let mut store = load(repo)?;
    let result = action(&mut store)?;
    crate::workspace_projection::write_atomic(&path, &serde_json::to_vec(&store)?)
        .map_err(io::Error::other)?;
    Ok(result)
}

fn audit(repo: &Path, value: Value) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(audit_path(repo))?;
    let mut bytes = serde_json::to_vec(&crate::user_instruction::redact_json(value))?;
    bytes.push(b'\n');
    file.write_all(&bytes)?;
    file.sync_all()
}

/// One operation the Project Manager ran, as the record of it says.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct OperationOutcome {
    pub event: String,
    pub at: UtcTimestamp,
    pub operation: String,
    #[serde(default)]
    pub params: Value,
    pub permission_stage: String,
    #[serde(default)]
    pub after: Value,
}

/// The operations that ended after `since`, the oldest first. Reads the whole
/// record, so it is for a rare look and not for a screen.
pub fn outcomes_since(repo: &Path, since: UtcTimestamp) -> io::Result<Vec<OperationOutcome>> {
    let content = match fs::read_to_string(audit_path(repo)) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let ended = |outcome: &OperationOutcome| {
        matches!(outcome.event.as_str(), "succeeded" | "failed") && outcome.at > since
    };
    // Other lines are approvals and starts, which have no end.
    Ok(content
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .filter(ended)
        .collect())
}

/// Only call after a native human decision; no JSON caller supplies that decision.
pub fn record_approval(
    repo: &Path,
    intent: &OperationIntent,
    reason: &str,
    rollback: &str,
    standing: bool,
) -> io::Result<Approval> {
    let scope = intent.scope()?;
    if reason.trim().is_empty() || rollback.trim().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "reason and rollback are required",
        ));
    }
    let approval = Approval {
        id: uuid::Uuid::new_v4().to_string(),
        scope,
        reason: crate::user_instruction::redact(reason),
        rollback: crate::user_instruction::redact(rollback),
        standing,
        revoked: false,
        consumed: false,
        created_at: UtcTimestamp::now(),
    };
    locked(repo, |store| {
        audit(
            repo,
            serde_json::json!({"event":"native_approval", "approval":approval}),
        )?;
        store.approvals.push(approval.clone());
        Ok(approval)
    })
}

pub fn approvals(repo: &Path) -> io::Result<Vec<Approval>> {
    Ok(load(repo)?.approvals)
}

pub fn revoke(repo: &Path, id: &str) -> io::Result<()> {
    locked(repo, |store| {
        let approval = store
            .approvals
            .iter_mut()
            .find(|entry| entry.id == id)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "approval not found in this repository",
                )
            })?;
        approval.revoked = true;
        audit(
            repo,
            serde_json::json!({"event":"revoked", "approval_id":id}),
        )
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attempt {
    pub id: String,
    pub scope: OperationScope,
    pub authority_id: String,
    pub permission_stage: String,
    pub caller_session: Option<String>,
    pub before: Value,
    /// Redacted effect parameters, so Reports can name the operation's target.
    #[serde(default)]
    pub params: Value,
}

fn permission_denied(detail: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, format!(
        "permission_stage=instruction_or_approval: {detail}; omit instruction_id and approval_id to run the operation under autonomous PM authority"))
}

struct Selection {
    id: String,
    stage: &'static str,
    consume_instruction: Option<String>,
    consume_approval: Option<usize>,
}

fn select_authority(
    repo: &Path,
    store: &Store,
    scope: &OperationScope,
    authorization: &Authorization,
    replay: Option<&Attempt>,
) -> io::Result<Selection> {
    if needs_confirmation(&scope.operation) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "`{}` runs only after the user approves that exact run on its Decide card",
                scope.operation
            ),
        ));
    }
    if authorization.instruction_id.is_some() && authorization.approval_id.is_some() {
        return Err(permission_denied("choose one authority id"));
    }
    if replay.is_some_and(|attempt| &attempt.scope != scope) {
        return Err(permission_denied("replay differs from the accepted scope"));
    }
    let matches_attempt = |id: &str, stage: &str| {
        replay.is_none_or(|attempt| attempt.authority_id == id && attempt.permission_stage == stage)
    };
    // Issue #8083: no id means the PM proceeds without asking. A replay of a
    // receipt accepted under a legacy stored approval keeps its own source.
    if authorization.instruction_id.is_none()
        && authorization.approval_id.is_none()
        && replay.is_none_or(|attempt| attempt.permission_stage == AUTONOMOUS)
    {
        return Ok(Selection {
            id: AUTONOMOUS.into(),
            stage: AUTONOMOUS,
            consume_instruction: None,
            consume_approval: None,
        });
    }
    if let Some(id) = &authorization.instruction_id {
        let instructions = crate::user_instruction::load(repo).map_err(io::Error::other)?;
        let instruction = instructions
            .iter()
            .find(|entry| &entry.id == id)
            .filter(|entry| {
                entry.superseded_by.is_none()
                    && entry.authority.is_some()
                    && entry.kind != crate::user_instruction::UserInstructionKind::Question
                    && entry.authorizations.contains(scope)
                    && matches_attempt(id, "instruction")
            })
            .ok_or_else(|| {
                permission_denied(
                    "instruction does not authorize this exact operation and parameters",
                )
            })?;
        let consumption = format!("{id}:{}:{}", scope.operation, scope.params_sha256);
        let one_off = instruction.kind == crate::user_instruction::UserInstructionKind::OneOff;
        if one_off && store.consumed_instructions.contains(&consumption) != replay.is_some() {
            return Err(permission_denied(if replay.is_some() {
                "replay lacks the accepted one-off instruction consumption"
            } else {
                "one-off instruction has already been consumed"
            }));
        }
        return Ok(Selection {
            id: id.clone(),
            stage: "instruction",
            consume_instruction: (one_off && replay.is_none()).then_some(consumption),
            consume_approval: None,
        });
    }
    // These remembered permissions remain fixed to the reviewed head or the
    // exact policy request/CAS instead of granting future, different effects.
    let exact_scope_required = matches!(
        scope.operation.as_str(),
        "pr.auto_merge.enable"
            | "project.execution.choose"
            | "actions.release_policy.add"
            | "actions.release_policy.rollback"
            | "actions.diagnostic.policy.add"
            | "actions.diagnostic.policy.rollback"
    );
    let (index, approval) = store
        .approvals
        .iter()
        .enumerate()
        .find(|(_, entry)| {
            !entry.revoked
                && if replay.is_some() && !entry.standing {
                    entry.consumed
                } else {
                    !entry.consumed
                }
                && entry.scope.operation == scope.operation
                && match &authorization.approval_id {
                    Some(id) => &entry.id == id && (entry.standing || &entry.scope == scope),
                    None => entry.standing,
                }
                && (!exact_scope_required || &entry.scope == scope)
                && matches_attempt(&entry.id, "approval")
        })
        .ok_or_else(|| permission_denied("no applicable human approval"))?;
    Ok(Selection {
        id: approval.id.clone(),
        stage: "approval",
        consume_instruction: None,
        consume_approval: (!approval.standing && replay.is_none()).then_some(index),
    })
}

/// Read-only preflight; fixes an implicitly selected standing grant to its ID.
/// Call `authorize` again at acceptance to recheck and consume that authority.
pub fn check_authorization(
    repo: &Path,
    intent: &OperationIntent,
    authorization: &Authorization,
) -> io::Result<Authorization> {
    let selected = select_authority(repo, &load(repo)?, &intent.scope()?, authorization, None)?;
    Ok(if selected.stage == AUTONOMOUS {
        Authorization::default()
    } else if selected.stage == "instruction" {
        Authorization {
            instruction_id: Some(selected.id),
            approval_id: None,
        }
    } else {
        Authorization {
            instruction_id: None,
            approval_id: Some(selected.id),
        }
    })
}

/// Recheck authority for returning a completed request's recorded result only.
/// The caller authenticates the PM and loads `attempt` from its own completed
/// receipt; an untrusted supplied attempt is never proof of prior acceptance.
/// This does not consume a grant, write an audit, or authorize another effect.
pub fn authorize_replay(
    repo: &Path,
    intent: &OperationIntent,
    authorization: &Authorization,
    attempt: &Attempt,
) -> io::Result<()> {
    select_authority(
        repo,
        &load(repo)?,
        &intent.scope()?,
        authorization,
        Some(attempt),
    )?;
    Ok(())
}

/// Consumes one-off authority and writes the before audit before any effect.
pub fn authorize(
    repo: &Path,
    intent: &OperationIntent,
    authorization: &Authorization,
    caller: Option<&str>,
    before: Value,
) -> io::Result<Attempt> {
    let scope = intent.scope()?;
    if authorization.instruction_id.is_some() && authorization.approval_id.is_some() {
        return Err(permission_denied("choose one authority id"));
    }
    let project_choice = scope.operation == "project.execution.choose";
    if project_choice && caller.is_none_or(|caller| caller.trim().is_empty()) {
        return Err(permission_denied(
            "project choices require a PM Session identity",
        ));
    }
    locked(repo, |store| {
        if project_choice {
            if let Some(attempt) = store
                .project_choice_attempts
                .iter()
                .find(|attempt| attempt.scope == scope)
            {
                let same_source = match attempt.permission_stage.as_str() {
                    AUTONOMOUS => {
                        authorization.instruction_id.is_none()
                            && authorization.approval_id.is_none()
                    }
                    "instruction" => {
                        authorization.instruction_id.as_ref() == Some(&attempt.authority_id)
                    }
                    "approval" => {
                        authorization.approval_id.as_ref() == Some(&attempt.authority_id)
                            || (authorization.instruction_id.is_none()
                                && authorization.approval_id.is_none()
                                && store.approvals.iter().any(|approval| {
                                    approval.id == attempt.authority_id && approval.standing
                                }))
                    }
                    _ => false,
                };
                if attempt.caller_session.as_deref() != caller || !same_source {
                    return Err(permission_denied("project choice attempt belongs to a different PM Session or authority source"));
                }
                validate_project_choice_source(repo, store, attempt)?;
                return Ok(attempt.clone());
            }
        }
        let selected = select_authority(repo, store, &scope, authorization, None)?;
        if let Some(consumption) = selected.consume_instruction {
            store.consumed_instructions.push(consumption);
        }
        if let Some(index) = selected.consume_approval {
            store.approvals[index].consumed = true;
        }
        let attempt = Attempt {
            id: uuid::Uuid::new_v4().to_string(),
            scope,
            authority_id: selected.id,
            permission_stage: selected.stage.into(),
            caller_session: caller.map(str::to_owned),
            before: if project_choice {
                crate::user_instruction::redact_json(before)
            } else {
                before
            },
            params: crate::user_instruction::redact_json(intent.params.clone()),
        };
        audit(
            repo,
            serde_json::json!({"event":"authorized", "at":UtcTimestamp::now(), "attempt":attempt}),
        )?;
        if project_choice {
            store.project_choice_attempts.push(attempt.clone());
        }
        Ok(attempt)
    })
}

/// What happens to one call of an operation the user must confirm.
#[derive(Debug, Clone)]
pub enum ConfirmedAuthorization {
    /// The approval is spent and the audit written; run the effect once.
    Granted(Box<Attempt>),
    /// Nothing ran. The user has this Decide card to answer.
    Waiting(String),
    /// Nothing ran. The user answered this card without approving it.
    Declined(String),
}

/// What the card that asks for an approval says.
#[derive(Debug, Clone, Default)]
pub struct ConfirmationText {
    /// The exact text of what is allowed.
    pub materials: String,
    /// What gwt does with the answer.
    pub note: String,
    /// What the run does, in one or two sentences.
    pub effect: String,
    /// Why the PM asks for it.
    pub reason: Option<String>,
    /// What the card names beside the parameters.
    pub about: Vec<crate::pm_change::ChangeRow>,
}

/// Spend the user's approval of this exact operation, or ask for it.
///
/// `settings` are the ones the run changes, as they are now. An approval given
/// while the card showed other ones is spent without running anything.
/// `describe` supplies the card text only when a new card is needed. The
/// approval is checked and spent under one lock, so two calls racing on it run
/// the effect once.
pub fn authorize_confirmed(
    repo: &Path,
    intent: &OperationIntent,
    caller: &str,
    before: Value,
    settings: Option<&Value>,
    describe: impl FnOnce() -> ConfirmationText,
) -> io::Result<ConfirmedAuthorization> {
    use crate::decision_queue::{self as queue, OperationConfirmation};
    let scope = intent.scope()?;
    if !needs_confirmation(&scope.operation) || caller.trim().is_empty() {
        return Err(permission_denied(
            "a confirmed operation and a PM Session identity are required",
        ));
    }
    let settings = settings
        .map(|settings| serde_json::to_vec(&canonical_value(settings)))
        .transpose()?
        .map(|settings| digest(&settings));
    locked(repo, |store| {
        let mut asked_again = false;
        match queue::operation_confirmation(repo, &scope).map_err(io::Error::other)? {
            // The user approved a change to settings that are no longer there.
            // The approval is spent, and the card that follows shows today's.
            OperationConfirmation::Approved(id)
                if !store.consumed_confirmations.contains(&id)
                    && store.confirmed_settings.get(&id).map_or(
                        // Nothing says what this card named: no list is approved.
                        CONFIRMED_DELETIONS.contains(&scope.operation.as_str()),
                        |shown| settings.as_ref() != Some(shown),
                    ) =>
            {
                asked_again = true;
                store.confirmed_settings.remove(&id);
                store.consumed_confirmations.push(id.clone());
                audit(
                    repo,
                    serde_json::json!({"event":"confirmation_outdated", "at":UtcTimestamp::now(),
                        "decision_id":id, "scope":scope, "caller_session":caller}),
                )?;
            }
            OperationConfirmation::Approved(id) if !store.consumed_confirmations.contains(&id) => {
                store.confirmed_settings.remove(&id);
                store.consumed_confirmations.push(id.clone());
                let attempt = Attempt {
                    id: uuid::Uuid::new_v4().to_string(),
                    scope: scope.clone(),
                    authority_id: id,
                    permission_stage: CONFIRMED.into(),
                    caller_session: Some(caller.to_owned()),
                    before,
                    params: crate::user_instruction::redact_json(intent.params.clone()),
                };
                audit(
                    repo,
                    serde_json::json!({"event":"authorized", "at":UtcTimestamp::now(), "attempt":attempt}),
                )?;
                return Ok(ConfirmedAuthorization::Granted(Box::new(attempt)));
            }
            OperationConfirmation::Waiting(id) => return Ok(ConfirmedAuthorization::Waiting(id)),
            // A "no" is for the list the card showed, not for a later one.
            OperationConfirmation::Declined(id)
                if CONFIRMED_DELETIONS.contains(&scope.operation.as_str())
                    && store
                        .confirmed_settings
                        .get(&id)
                        .is_some_and(|shown| settings.as_ref() != Some(shown)) =>
            {
                store.confirmed_settings.remove(&id);
            }
            OperationConfirmation::Declined(id) => return Ok(ConfirmedAuthorization::Declined(id)),
            OperationConfirmation::Approved(_) | OperationConfirmation::None => {}
        }
        let text = describe();
        let mut card = crate::pm_change::ChangeCard::new(&scope.operation, 0);
        card.effect = Some(if asked_again {
            let why = if CONFIRMED_DELETIONS.contains(&scope.operation.as_str()) {
                DELETION_ASKED_AGAIN
            } else {
                ASKED_AGAIN
            };
            format!("{why} {}", text.effect)
        } else {
            text.effect
        });
        card.add(crate::pm_change::asked(
            &scope.operation,
            &intent.params,
            &before,
            text.reason.as_deref(),
            text.about,
        ));
        let item = queue::register_operation_confirmation(
            repo,
            &scope,
            &text.materials,
            &text.note,
            Some(card),
        )
        .map_err(io::Error::other)?;
        audit(
            repo,
            serde_json::json!({"event":"confirmation_requested", "at":UtcTimestamp::now(),
                "decision_id":item.id, "scope":scope, "caller_session":caller}),
        )?;
        if let Some(settings) = settings {
            store.confirmed_settings.insert(item.id.clone(), settings);
        }
        Ok(ConfirmedAuthorization::Waiting(item.id))
    })
}

/// One call of an operation that the user's ask-first rule holds back.
#[derive(Debug, Clone)]
pub struct HeldStep<'a> {
    pub operation: &'a str,
    pub params: &'a Value,
    pub caller: &'a str,
    pub waiter: crate::decision_queue::Waiter,
    pub issue: Option<u64>,
    pub rule: &'a crate::user_rule::Rule,
    /// Whether this call takes the step. One that only hands it on leaves the
    /// approval for the call that does.
    pub takes_it: bool,
}

/// Where a [`HeldStep`] stands with the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeldAnswer {
    /// The user allowed this exact step once.
    Allowed,
    Waiting(String),
    Declined(String),
}

/// Spend the user's approval of one held step, or ask for it. It adds an
/// approval to an operation and replaces none: whatever else the operation
/// needs is checked after it.
pub fn ask_for_held_step(repo: &Path, step: &HeldStep<'_>) -> io::Result<HeldAnswer> {
    use crate::decision_queue::{self as queue, OperationConfirmation};
    let scope = OperationScope {
        operation: step.operation.into(),
        params_sha256: digest(&serde_json::to_vec(&canonical_value(step.params))?),
    };
    locked(repo, |store| {
        match queue::operation_confirmation(repo, &scope).map_err(io::Error::other)? {
            OperationConfirmation::Approved(id) if !store.consumed_confirmations.contains(&id) => {
                if step.takes_it {
                    store.consumed_confirmations.push(id.clone());
                    audit(
                        repo,
                        serde_json::json!({"event":"rule_step_allowed", "at":UtcTimestamp::now(),
                            "decision_id":id, "scope":scope, "caller_session":step.caller,
                            "rule":step.rule.text}),
                    )?;
                }
                return Ok(HeldAnswer::Allowed);
            }
            OperationConfirmation::Declined(id) => return Ok(HeldAnswer::Declined(id)),
            // Whoever else wants the same step waits on the same card.
            OperationConfirmation::Waiting(_)
            | OperationConfirmation::Approved(_)
            | OperationConfirmation::None => {}
        }
        let materials = serde_json::to_string_pretty(step.params)?;
        if !crate::pm_change::shows_in_full(&materials) {
            return Err(permission_denied(
                "the step has a value that looks like a secret, so its card could not show all of it; ask in your own words with `decision.register`",
            ));
        }
        let act = crate::user_rule::act_words(step.operation)
            .ok_or_else(|| permission_denied("no rule can hold this operation"))?;
        let mut changed = crate::pm_change::ChangeCard::new(step.operation, 0);
        changed.effect = Some(format!("Your rule holds this back: {}", step.rule.title()));
        changed.add(crate::pm_change::asked(
            step.operation,
            step.params,
            &Value::Null,
            None,
            Vec::new(),
        ));
        let item = queue::register_rule_question(
            repo,
            queue::RuleQuestion {
                scope: &scope,
                waiter: step.waiter.clone(),
                issue: step.issue,
                act,
                rule: &step.rule.text,
                materials: &materials,
                changed,
            },
        )
        .map_err(io::Error::other)?;
        audit(
            repo,
            serde_json::json!({"event":"rule_step_asked", "at":UtcTimestamp::now(),
                "decision_id":item.id, "scope":scope, "caller_session":step.caller,
                "rule":step.rule.text}),
        )?;
        Ok(HeldAnswer::Waiting(item.id))
    })
}

/// A validated PM choice holds revoke/supersede locks until policy publication.
pub struct ProjectChoiceAttemptGuard {
    attempt: Attempt,
    _authorization_lock: fs::File,
    _instruction_lock: fs::File,
}

impl std::ops::Deref for ProjectChoiceAttemptGuard {
    type Target = Attempt;

    fn deref(&self) -> &Self::Target {
        &self.attempt
    }
}

/// Validate the exact, already-authorized PM intent at the physical owner.
/// Keep the returned guard through publication, then release it before effects.
pub fn validate_project_choice_attempt(
    repo: &Path,
    intent: &OperationIntent,
    caller: &str,
    source_id: &str,
) -> io::Result<ProjectChoiceAttemptGuard> {
    let scope = intent.scope()?;
    if scope.operation != "project.execution.choose"
        || caller.trim().is_empty()
        || source_id.trim().is_empty()
    {
        return Err(permission_denied(
            "an exact Project choice, PM Session and authority source are required",
        ));
    }
    // Keep the same order as authorization: PM authority precedes instruction
    // reads. The instruction writer never acquires the PM authorization lock.
    let authorization_lock = lock_authorizations(repo)?;
    let instruction_path = crate::user_instruction::instructions_path(repo);
    fs::create_dir_all(instruction_path.parent().expect("instruction parent"))?;
    let instruction_lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(instruction_path.with_extension("lock"))?;
    instruction_lock.lock_exclusive()?;
    let store = load(repo)?;
    let attempt = store.project_choice_attempts.iter().find(|attempt| {
        attempt.scope == scope && attempt.caller_session.as_deref() == Some(caller)
            && attempt.authority_id == source_id
    }).ok_or_else(|| permission_denied("no persisted authorization attempt matches this Project choice, PM Session and source"))?;
    validate_project_choice_source(repo, &store, attempt)?;
    Ok(ProjectChoiceAttemptGuard {
        attempt: attempt.clone(),
        _authorization_lock: authorization_lock,
        _instruction_lock: instruction_lock,
    })
}

fn validate_project_choice_source(repo: &Path, store: &Store, attempt: &Attempt) -> io::Result<()> {
    let active = match attempt.permission_stage.as_str() {
        AUTONOMOUS => attempt.authority_id == AUTONOMOUS,
        "instruction" => crate::user_instruction::load(repo)
            .map_err(io::Error::other)?
            .iter()
            .any(|instruction| {
                instruction.id == attempt.authority_id
                    && instruction.superseded_by.is_none()
                    && instruction.authority.is_some()
                    && instruction.kind != crate::user_instruction::UserInstructionKind::Question
                    && instruction.authorizations.contains(&attempt.scope)
            }),
        "approval" => store.approvals.iter().any(|approval| {
            approval.id == attempt.authority_id
                && !approval.revoked
                && approval.scope == attempt.scope
        }),
        _ => false,
    };
    if active {
        Ok(())
    } else {
        Err(permission_denied("the Project choice attempt's exact human authority was revoked, superseded or no longer applies"))
    }
}

impl Attempt {
    /// Audit the outcome, then surface it in Reports and, for an autonomous
    /// lasting change, as a keep-or-undo Decide card. The audit is canonical:
    /// a Reports or Decide failure is logged and never undoes the effect.
    pub fn finish(&self, repo: &Path, succeeded: bool, after: Value) -> io::Result<()> {
        let at = UtcTimestamp::now();
        locked(repo, |_| {
            audit(
                repo,
                serde_json::json!({
                    "event":if succeeded {"succeeded"} else {"failed"}, "at":at,
                    "attempt_id":self.id, "operation":self.scope.operation,
                    "params":self.params, "permission_stage":self.permission_stage,
                    "authority_id":self.authority_id, "before":self.before, "after":after,
                }),
            )
        })?;
        let report = self.report_body(repo, succeeded, at);
        if let Err(error) = crate::pm_report::post_report(
            repo,
            crate::pm_report::PmReportKind::Progress,
            &report,
            None,
        ) {
            tracing::warn!(attempt = %self.id, %error, "PM operation report was not posted");
        }
        if succeeded
            && self.permission_stage == AUTONOMOUS
            && needs_ratification(&self.scope.operation)
        {
            if let Err(error) = crate::decision_queue::register_pm_ratification(
                repo,
                &self.scope.operation,
                &format!("- {at}: {} (attempt {})", self.target(), self.id),
                crate::pm_change::done(
                    at,
                    &self.id,
                    &self.scope.operation,
                    &self.params,
                    &self.before,
                ),
            ) {
                tracing::warn!(attempt = %self.id, %error, "PM operation Decide card was not registered");
            }
        }
        Ok(())
    }

    fn target(&self) -> String {
        let mut target = serde_json::to_string(&self.params).unwrap_or_default();
        if target.len() > 2048 {
            let mut end = 2048;
            while !target.is_char_boundary(end) {
                end -= 1;
            }
            target.truncate(end);
            target.push('…');
        }
        target
    }

    fn report_body(&self, repo: &Path, succeeded: bool, at: UtcTimestamp) -> String {
        let authority = match self.permission_stage.as_str() {
            "instruction" => format!("instruction `{}`", self.authority_id),
            "approval" => format!("legacy approval `{}`", self.authority_id),
            CONFIRMED => format!("approved by the user on decision `{}`", self.authority_id),
            _ => "autonomous PM execution (no instruction id)".to_string(),
        };
        format!(
            "PM operation {}: `{}`\n\n- Target: `{}`\n- At: {at}\n- Authority: {authority}\n- Attempt: {}\n- Audit: {}",
            if succeeded { "executed" } else { "failed" },
            self.scope.operation,
            self.target(),
            self.id,
            audit_path(repo).display(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::ScopedGwtHome;

    fn authority_bytes(repo: &Path) -> [Option<Vec<u8>>; 3] {
        [
            fs::read(store_path(repo)).ok(),
            fs::read(audit_path(repo)).ok(),
            fs::read(crate::user_instruction::instructions_path(repo)).ok(),
        ]
    }

    #[test]
    fn canonical_pm_checkout_shares_authority_and_audit_with_owner_project() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("originless-repo");
        fs::create_dir_all(&repo).unwrap();
        let pm = crate::pm_peer::project_dir(&repo).join("pm/worktree");
        fs::create_dir_all(&pm).unwrap();
        assert_ne!(
            crate::paths::resolve_project_scope(&repo).hash,
            crate::paths::resolve_project_scope(&pm).hash
        );
        assert_eq!(store_path(&pm), store_path(&repo));
        assert_eq!(audit_path(&pm), audit_path(&repo));
        let intent = project_choice_intent();
        let approval =
            record_approval(&pm, &intent, "Continue this Project", "Stop it", false).unwrap();
        assert_eq!(approvals(&repo).unwrap()[0].id, approval.id);
        revoke(&pm, &approval.id).unwrap();
        assert!(approvals(&repo).unwrap()[0].revoked);
    }

    #[test]
    fn one_off_approval_preflight_and_completed_replay_are_read_only() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let intent = OperationIntent {
            operation: "update.settings.set".into(),
            params: serde_json::json!({"auto_apply_updates":true}),
        };
        let before = authority_bytes(&repo);
        // Issue #8083: without an id the preflight selects autonomous authority.
        assert_eq!(
            check_authorization(&repo, &intent, &Authorization::default()).unwrap(),
            Authorization::default()
        );
        assert_eq!(before, authority_bytes(&repo));
        let approval =
            record_approval(&repo, &intent, "Enable updates", "Disable updates", false).unwrap();
        let authorization = Authorization {
            instruction_id: None,
            approval_id: Some(approval.id.clone()),
        };
        let before = authority_bytes(&repo);
        assert_eq!(
            check_authorization(&repo, &intent, &authorization).unwrap(),
            authorization
        );
        assert_eq!(before, authority_bytes(&repo));
        let attempt = authorize(&repo, &intent, &authorization, Some("pm"), Value::Null).unwrap();
        attempt.finish(&repo, true, Value::Null).unwrap();
        let saved: Attempt =
            serde_json::from_value(serde_json::to_value(attempt).unwrap()).unwrap();
        let before = authority_bytes(&repo);
        assert!(check_authorization(&repo, &intent, &authorization).is_err());
        authorize_replay(&repo, &intent, &authorization, &saved).unwrap();
        let mut changed = intent.clone();
        changed.params["auto_apply_updates"] = false.into();
        assert!(authorize_replay(&repo, &changed, &authorization, &saved).is_err());
        assert!(authorize_replay(
            &home.path().join("foreign"),
            &intent,
            &authorization,
            &saved
        )
        .is_err());
        assert!(authorize_replay(&repo, &intent, &Authorization::default(), &saved).is_err());
        assert!(authorize_replay(
            &repo,
            &intent,
            &Authorization {
                instruction_id: None,
                approval_id: Some("another-approval".into()),
            },
            &saved
        )
        .is_err());
        assert_eq!(before, authority_bytes(&repo));
        revoke(&repo, &approval.id).unwrap();
        let before = authority_bytes(&repo);
        assert!(authorize_replay(&repo, &intent, &authorization, &saved).is_err());
        assert_eq!(before, authority_bytes(&repo));
    }

    fn scoped_instruction(
        repo: &Path,
        intent: &OperationIntent,
        kind: crate::user_instruction::UserInstructionKind,
        turn: &str,
        supersedes: Vec<String>,
    ) -> crate::user_instruction::UserInstruction {
        crate::user_instruction::record_from_prompt(
            repo,
            crate::user_instruction::UserInstructionInput {
                original: format!("Enable updates for test turn {turn}"),
                summary: "Enable updates".into(),
                answer: "Use the scoped settings operation".into(),
                actions: vec!["Enable updates".into()],
                issue_numbers: vec![4249],
                kind,
                supersedes,
                authorizations: vec![intent.clone()],
            },
            "pm",
            turn,
        )
        .unwrap()
    }

    #[test]
    fn instruction_replay_requires_the_current_exact_human_authority() {
        use crate::user_instruction::UserInstructionKind;
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let intent = OperationIntent {
            operation: "update.settings.set".into(),
            params: serde_json::json!({"auto_apply_updates":true}),
        };
        let instruction = scoped_instruction(
            &repo,
            &intent,
            UserInstructionKind::OneOff,
            "one-off",
            vec![],
        );
        let authorization = Authorization {
            instruction_id: Some(instruction.id),
            approval_id: None,
        };
        let attempt = authorize(&repo, &intent, &authorization, Some("pm"), Value::Null).unwrap();
        attempt.finish(&repo, true, Value::Null).unwrap();
        let before = authority_bytes(&repo);
        assert!(check_authorization(&repo, &intent, &authorization).is_err());
        authorize_replay(&repo, &intent, &authorization, &attempt).unwrap();
        assert_eq!(before, authority_bytes(&repo));

        let instruction = scoped_instruction(
            &repo,
            &intent,
            UserInstructionKind::Standing,
            "standing",
            vec![],
        );
        let authorization = Authorization {
            instruction_id: Some(instruction.id.clone()),
            approval_id: None,
        };
        let attempt = authorize(&repo, &intent, &authorization, Some("pm"), Value::Null).unwrap();
        attempt.finish(&repo, true, Value::Null).unwrap();
        let before = authority_bytes(&repo);
        authorize_replay(&repo, &intent, &authorization, &attempt).unwrap();
        let mut changed = intent.clone();
        changed.params["auto_apply_updates"] = false.into();
        assert!(authorize_replay(&repo, &changed, &authorization, &attempt).is_err());
        assert_eq!(before, authority_bytes(&repo));
        scoped_instruction(
            &repo,
            &intent,
            UserInstructionKind::Standing,
            "superseding",
            vec![instruction.id],
        );
        let before = authority_bytes(&repo);
        assert!(authorize_replay(&repo, &intent, &authorization, &attempt).is_err());
        assert_eq!(before, authority_bytes(&repo));
    }

    #[test]
    fn release_policy_scopes_require_exact_parameters_even_with_standing_approval() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        for operation in [
            "actions.release_policy.add",
            "actions.release_policy.rollback",
            "actions.diagnostic.policy.add",
            "actions.diagnostic.policy.rollback",
        ] {
            let intent = OperationIntent {
                operation: operation.into(),
                params: serde_json::json!({
                    "request_id":"b4ae91f1-98f3-4fa6-929c-8ce5e3510597",
                    "expected_token":"a".repeat(64),
                    "reason":"Permit the release workflow"
                }),
            };
            assert!(intent.scope().is_ok(), "missing bounded scope: {operation}");
            let approval = record_approval(
                &repo,
                &intent,
                "Permit the release workflow",
                "Roll back this addition",
                true,
            )
            .unwrap();
            let authorization = Authorization {
                instruction_id: None,
                approval_id: Some(approval.id),
            };
            let before = authority_bytes(&repo);
            assert_eq!(
                check_authorization(&repo, &intent, &authorization).unwrap(),
                authorization
            );
            assert_eq!(before, authority_bytes(&repo));
            assert!(authorize(&repo, &intent, &authorization, Some("pm"), Value::Null).is_ok());
            let before = (
                fs::read(store_path(&repo)).unwrap(),
                fs::read(audit_path(&repo)).unwrap(),
            );
            let mut changed = intent.clone();
            changed.params["expected_token"] = "b".repeat(64).into();
            assert!(authorize(&repo, &changed, &authorization, Some("pm"), Value::Null).is_err());
            changed = intent.clone();
            changed.params["request_id"] = "cbd15e96-bc2b-478c-a354-302baf307de4".into();
            assert!(authorize(&repo, &changed, &authorization, Some("pm"), Value::Null).is_err());
            assert_eq!(
                before,
                (
                    fs::read(store_path(&repo)).unwrap(),
                    fs::read(audit_path(&repo)).unwrap()
                )
            );
        }
    }

    #[test]
    fn authorization_scope_ignores_nested_object_key_order() {
        let first = OperationIntent {
            operation: "repository.required_checks.update".into(),
            params: serde_json::from_str(
                r#"{"branch":"develop","checks":[{"context":"CI","app_id":1234}],"strict":false}"#,
            )
            .unwrap(),
        };
        let second = OperationIntent {
            operation: first.operation.clone(),
            params: serde_json::from_str(
                r#"{"strict":false,"checks":[{"app_id":1234,"context":"CI"}],"branch":"develop"}"#,
            )
            .unwrap(),
        };
        assert_eq!(first.scope().unwrap(), second.scope().unwrap());
    }

    #[test]
    fn project_execution_approval_stays_bound_to_exact_choice_and_generation() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let intent = OperationIntent {
            operation: "project.execution.choose".into(),
            params: serde_json::json!({"operation_id":"00000000-0000-4000-8000-000000000001","expected_revision":0,"expected_generation":1,"choice":"continue"}),
        };
        let approval = record_approval(
            &repo,
            &intent,
            "Continue this project",
            "Stop this project",
            true,
        )
        .unwrap();
        let authorization = Authorization {
            instruction_id: None,
            approval_id: Some(approval.id),
        };
        let first = authorize(&repo, &intent, &authorization, Some("pm"), Value::Null).unwrap();
        assert_eq!(
            authorize(
                &repo,
                &intent,
                &Authorization::default(),
                Some("pm"),
                Value::Null
            )
            .unwrap()
            .id,
            first.id
        );
        assert!(authorize(
            &repo,
            &intent,
            &authorization,
            Some("foreign-pm"),
            Value::Null
        )
        .is_err());
        for (field, value) in [
            ("choice", serde_json::json!("stop")),
            ("expected_generation", serde_json::json!(2)),
            (
                "operation_id",
                serde_json::json!("00000000-0000-4000-8000-000000000002"),
            ),
        ] {
            let mut changed = intent.clone();
            changed.params[field] = value;
            assert!(authorize(&repo, &changed, &authorization, Some("pm"), Value::Null).is_err());
        }
    }

    fn project_choice_intent() -> OperationIntent {
        OperationIntent {
            operation: "project.execution.choose".into(),
            params: serde_json::json!({"operation_id":"00000000-0000-4000-8000-000000000001","expected_revision":0,"expected_generation":7,"choice":"continue"}),
        }
    }

    fn project_choice_instruction(
        repo: &Path,
        intent: &OperationIntent,
        kind: crate::user_instruction::UserInstructionKind,
        turn: &str,
        supersedes: Vec<String>,
    ) -> crate::user_instruction::UserInstruction {
        crate::user_instruction::record_from_prompt(
            repo,
            crate::user_instruction::UserInstructionInput {
                original: "Continue this project".into(),
                summary: "Continue project".into(),
                answer: "Continue the admitted work".into(),
                actions: vec![],
                issue_numbers: vec![],
                kind,
                supersedes,
                authorizations: vec![intent.clone()],
            },
            "pm",
            turn,
        )
        .unwrap()
    }

    #[test]
    fn project_choice_one_off_instruction_retries_only_its_exact_attempt() {
        use crate::user_instruction::UserInstructionKind;
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let intent = project_choice_intent();
        let instruction = project_choice_instruction(
            &repo,
            &intent,
            UserInstructionKind::OneOff,
            "turn-1",
            vec![],
        );
        let authorization = Authorization {
            instruction_id: Some(instruction.id.clone()),
            approval_id: None,
        };
        let first = authorize(
            &repo,
            &intent,
            &authorization,
            Some("pm"),
            serde_json::json!({"revision":0,"access_token":"private-before-value"}),
        )
        .unwrap();
        assert!(
            !crate::project_execution_policy::policy_path(&repo).exists(),
            "authorization precedes a failed or missing runtime dispatch"
        );
        let retry = authorize(
            &repo,
            &intent,
            &authorization,
            Some("pm"),
            serde_json::json!({"revision":99}),
        )
        .expect("retry the exact consumed one-off after a missing ACK");
        assert_eq!(retry.id, first.id);
        assert_eq!(retry.before, first.before);
        assert!(!fs::read_to_string(store_path(&repo))
            .unwrap()
            .contains("private-before-value"));
        assert_eq!(
            validate_project_choice_attempt(&repo, &intent, "pm", &instruction.id)
                .unwrap()
                .id,
            first.id
        );
        assert!(authorize(
            &repo,
            &intent,
            &authorization,
            Some("foreign-pm"),
            Value::Null
        )
        .is_err());
        assert!(
            validate_project_choice_attempt(&repo, &intent, "foreign-pm", &instruction.id).is_err()
        );
        let mut changed = intent.clone();
        changed.params["operation_id"] = "00000000-0000-4000-8000-000000000002".into();
        assert!(authorize(&repo, &changed, &authorization, Some("pm"), Value::Null).is_err());
        assert!(validate_project_choice_attempt(&repo, &changed, "pm", &instruction.id).is_err());
    }

    #[test]
    fn project_choice_attempt_rejects_a_superseded_standing_instruction() {
        use crate::user_instruction::UserInstructionKind;
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let intent = project_choice_intent();
        let instruction = project_choice_instruction(
            &repo,
            &intent,
            UserInstructionKind::Standing,
            "turn-1",
            vec![],
        );
        let authorization = Authorization {
            instruction_id: Some(instruction.id.clone()),
            approval_id: None,
        };
        authorize(&repo, &intent, &authorization, Some("pm"), Value::Null).unwrap();
        assert!(validate_project_choice_attempt(&repo, &intent, "pm", &instruction.id).is_ok());
        project_choice_instruction(
            &repo,
            &intent,
            UserInstructionKind::Standing,
            "turn-2",
            vec![instruction.id.clone()],
        );
        assert!(authorize(&repo, &intent, &authorization, Some("pm"), Value::Null).is_err());
        assert!(validate_project_choice_attempt(&repo, &intent, "pm", &instruction.id).is_err());
    }

    #[test]
    fn project_choice_one_off_approval_retries_without_regranting_or_ignoring_revocation() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let intent = project_choice_intent();
        let approval =
            record_approval(&repo, &intent, "Continue this project", "Stop it", false).unwrap();
        let authorization = Authorization {
            instruction_id: None,
            approval_id: Some(approval.id.clone()),
        };
        let first = authorize(&repo, &intent, &authorization, Some("pm"), Value::Null).unwrap();
        let retry = authorize(&repo, &intent, &authorization, Some("pm"), Value::Null)
            .expect("one-off approval resumes its saved exact attempt");
        assert_eq!(retry.id, first.id);
        assert!(approvals(&repo).unwrap()[0].consumed);
        assert!(authorize(
            &repo,
            &intent,
            &Authorization::default(),
            Some("pm"),
            Value::Null
        )
        .is_err());
        assert_eq!(
            validate_project_choice_attempt(&repo, &intent, "pm", &approval.id)
                .unwrap()
                .id,
            first.id
        );
        let publication =
            validate_project_choice_attempt(&repo, &intent, "pm", &approval.id).unwrap();
        for path in [
            store_path(&repo).with_extension("lock"),
            crate::user_instruction::instructions_path(&repo).with_extension("lock"),
        ] {
            let probe = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&path)
                .unwrap();
            assert!(
                probe.try_lock_exclusive().is_err(),
                "the validated choice must fence revoke and supersede until publication: {}",
                path.display()
            );
        }
        drop(publication);
        assert!(validate_project_choice_attempt(&repo, &intent, "pm", "foreign-source").is_err());
        assert!(authorize(
            &repo,
            &intent,
            &authorization,
            Some("foreign-pm"),
            Value::Null
        )
        .is_err());
        let mut changed = intent.clone();
        changed.params["choice"] = "stop".into();
        assert!(authorize(&repo, &changed, &authorization, Some("pm"), Value::Null).is_err());
        revoke(&repo, &approval.id).unwrap();
        assert!(authorize(&repo, &intent, &authorization, Some("pm"), Value::Null).is_err());
        assert!(validate_project_choice_attempt(&repo, &intent, "pm", &approval.id).is_err());
    }

    #[test]
    fn remembered_external_auto_merge_permission_stays_bound_to_pr_and_sha() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let intent = OperationIntent {
            operation: "pr.auto_merge.enable".into(),
            params: serde_json::json!({"number":17,"reviewed_head_sha":"a".repeat(40)}),
        };
        let approval = record_approval(
            &repo,
            &intent,
            "Review external contribution",
            "Disable auto-merge before merge",
            true,
        )
        .unwrap();
        let authorization = Authorization {
            approval_id: Some(approval.id),
            instruction_id: None,
        };
        assert!(authorize(&repo, &intent, &authorization, Some("pm"), Value::Null).is_ok());
        let mut changed = intent.clone();
        changed.params["reviewed_head_sha"] = "b".repeat(40).into();
        assert!(authorize(&repo, &changed, &authorization, Some("pm"), Value::Null).is_err());
        changed.params = serde_json::json!({"number":18,"reviewed_head_sha":"a".repeat(40)});
        assert!(authorize(&repo, &changed, &authorization, Some("pm"), Value::Null).is_err());
    }

    #[test]
    fn only_what_ended_after_the_time_asked_for_is_an_outcome() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let at = |text: &str| UtcTimestamp::parse_rfc3339(text).unwrap();
        assert!(outcomes_since(&repo, at("2026-12-01T00:00:00Z"))
            .unwrap()
            .is_empty());
        fs::create_dir_all(audit_path(&repo).parent().unwrap()).unwrap();
        for (event, time) in [
            ("succeeded", "2026-12-01T00:00:00Z"),
            ("started", "2026-12-02T00:00:00Z"),
            ("failed", "2026-12-02T00:00:01Z"),
        ] {
            let line = serde_json::json!({
                "event":event, "at":time, "operation":"issue.close",
                "params":{"number":7}, "permission_stage":AUTONOMOUS, "after":null,
            });
            audit(&repo, line).unwrap();
        }
        audit(
            &repo,
            serde_json::json!({"event":"revoked","approval_id":"a"}),
        )
        .unwrap();
        let since = outcomes_since(&repo, at("2026-12-01T00:00:00Z")).unwrap();
        assert_eq!(since.len(), 1);
        assert_eq!(since[0].event, "failed");
        assert_eq!(since[0].params["number"], 7);
    }

    #[test]
    fn authorization_audit_redacts_nested_secrets_before_persistence() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let intent = OperationIntent {
            operation: "discussion.create".into(),
            params: serde_json::json!({"enabled":true}),
        };
        let approval =
            record_approval(&repo, &intent, "Enable Board", "Disable Board", false).unwrap();
        let attempt = authorize(
            &repo,
            &intent,
            &Authorization {
                instruction_id: None,
                approval_id: Some(approval.id),
            },
            None,
            serde_json::json!({
                "nested":{"api_key":"before-private-value"},
                "items":["password=inline-private-value", {"access_token":"nested-private-value"}],
                "safe":"retain this state"
            }),
        )
        .unwrap();
        attempt
            .finish(
                &repo,
                true,
                serde_json::json!({
                    "authorization":{"Bearer":"after-private-value"},
                    "safe":"retain this result"
                }),
            )
            .unwrap();
        let audit = fs::read_to_string(audit_path(&repo)).unwrap();
        for secret in [
            "before-private-value",
            "inline-private-value",
            "nested-private-value",
            "after-private-value",
        ] {
            assert!(!audit.contains(secret), "audit exposed {secret}");
        }
        for line in audit.lines() {
            serde_json::from_str::<Value>(line).unwrap();
        }
        assert!(audit.contains("retain this state") && audit.contains("retain this result"));
    }

    /// Issue #8083 AC-1/3/6: no permission id, no stop — audited, reported
    /// and left as a keep-or-undo Decide card for lasting changes.
    #[test]
    fn operations_run_without_authority_ids_and_leave_reports_and_decide_cards() {
        use crate::decision_queue::{self, DecisionKind, DecisionStatus, Waiter};
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let auto_merge = OperationIntent {
            operation: "pr.auto_merge.enable".into(),
            params: serde_json::json!({"number":8083,"reviewed_head_sha":"a".repeat(40)}),
        };
        let settings = OperationIntent {
            operation: "update.settings.set".into(),
            params: serde_json::json!({"auto_apply_updates":true}),
        };
        for intent in [&auto_merge, &settings, &settings] {
            assert_eq!(
                check_authorization(&repo, intent, &Authorization::default()).unwrap(),
                Authorization::default()
            );
            let attempt = authorize(
                &repo,
                intent,
                &Authorization::default(),
                Some("pm"),
                Value::Null,
            )
            .unwrap();
            assert_eq!(attempt.permission_stage, AUTONOMOUS);
            attempt.finish(&repo, true, Value::Null).unwrap();
            authorize_replay(&repo, intent, &Authorization::default(), &attempt).unwrap();
        }

        let audit = fs::read_to_string(audit_path(&repo)).unwrap();
        let finished: Vec<Value> = audit
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .filter(|row: &Value| row["event"] == "succeeded")
            .collect();
        assert_eq!(finished.len(), 3);
        assert_eq!(finished[0]["operation"], "pr.auto_merge.enable");
        assert_eq!(finished[0]["params"]["number"], 8083);
        assert_eq!(finished[0]["permission_stage"], AUTONOMOUS);
        assert!(finished[0]["at"].is_string());

        let reports = crate::pm_report::load_reports(&repo).unwrap();
        assert_eq!(reports.len(), 3);
        assert!(reports[0].body.contains("`pr.auto_merge.enable`"));
        assert!(reports[0].body.contains("8083"));
        assert!(reports[0].body.contains("no instruction id"));

        // Routine PR delivery leaves no card; repeated settings runs share one.
        let open = decision_queue::list(&repo, None, false).unwrap();
        assert_eq!(open.len(), 1, "{open:?}");
        let card = &open[0];
        assert_eq!(card.kind, DecisionKind::PmDecision);
        assert_eq!(card.target, "pm-operation:update.settings.set");
        assert_eq!(card.waiters, vec![Waiter::Pm]);
        assert_eq!(card.options.len(), 2);
        assert_eq!(card.materials.lines().count(), 2);
        let changed = card.changed.as_ref().unwrap();
        assert_eq!(changed.changes.len(), 2);
        assert_eq!(changed.changes[0].rows[0].label, "Update gwt by itself");
        assert_eq!(decision_queue::snapshot(&repo).unwrap().waiting_count, 1);

        // The owner's answer decides keep or undo and reaches the PM.
        let answered = decision_queue::answer(
            &repo,
            &card.id,
            decision_queue::PM_RATIFICATION_OPTIONS[1],
            decision_queue::AnsweredBy::User,
        )
        .unwrap();
        assert_eq!(answered.status, DecisionStatus::Answered);
        let deliveries = decision_queue::pending_deliveries(&repo).unwrap();
        assert_eq!(deliveries.len(), 1);
        assert_eq!(deliveries[0].waiter, Waiter::Pm);
        assert!(deliveries[0].message.contains("Undo"));
        assert!(deliveries[0].message.contains("`update.settings.set`"));
        for change in &changed.changes {
            assert!(deliveries[0]
                .message
                .contains(change.attempt_id.as_deref().unwrap()));
        }
    }
}
