//! Exact GitHub CI evidence for Ready creation only (Issue #4214).
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiCreateRequest {
    pub base: String,
    pub head: String,
    pub head_sha: String,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequiredCheck {
    pub context: String,
    pub app_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiSnapshot {
    pub repository: String,
    pub repository_id: u64,
    pub base: String,
    pub base_sha: String,
    pub head: String,
    pub head_sha: String,
    pub policy: Value,
    pub required_checks: Vec<RequiredCheck>,
    pub check_runs: Vec<Value>,
    pub statuses: Vec<Value>,
    pub changed_files: Vec<String>,
    pub strict: bool,
    pub behind_by: u64,
}

fn valid_sha(sha: &str) -> bool {
    matches!(sha.len(), 40 | 64) && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn refused(reason: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("CI Ready creation refused: {reason}"))
}

impl CiSnapshot {
    pub fn validate(&self, request: &CiCreateRequest) -> io::Result<()> {
        if self.repository_id == 0
            || self.repository.split('/').count() != 2
            || self.base != request.base
            || self.head != request.head
            || self.head_sha != request.head_sha
            || !valid_sha(&self.head_sha)
            || !valid_sha(&self.base_sha)
            || self.base_sha == self.head_sha
        {
            return Err(refused(
                "repository, refs or exact pushed head do not match",
            ));
        }
        if self.required_checks.is_empty() {
            return Err(refused("mandatory check policy is empty or unknown"));
        }
        if self.strict && self.behind_by != 0 {
            return Err(refused(
                "the required strict policy needs an up-to-date head",
            ));
        }
        for required in &self.required_checks {
            if required.context.trim().is_empty() {
                return Err(refused("empty required context"));
            }
            let app_id = required.app_id.filter(|id| *id >= 0);
            let mut latest_runs = BTreeMap::new();
            for run in self
                .check_runs
                .iter()
                .filter(|run| run["name"].as_str() == Some(&required.context))
            {
                let app = run["app"]["id"]
                    .as_i64()
                    .ok_or_else(|| refused("check app is unknown"))?;
                if app_id.is_some_and(|required_app| required_app != app) {
                    continue;
                }
                let id = run["id"]
                    .as_u64()
                    .ok_or_else(|| refused("check retry identity is unknown"))?;
                if latest_runs
                    .get(&app)
                    .is_none_or(|(previous, _)| id > *previous)
                {
                    latest_runs.insert(app, (id, run));
                }
            }
            let latest_status = self
                .statuses
                .iter()
                .filter(|status| status["context"].as_str() == Some(&required.context))
                .map(|status| {
                    status["id"]
                        .as_u64()
                        .map(|id| (id, status))
                        .ok_or_else(|| refused("status retry identity is unknown"))
                })
                .collect::<io::Result<Vec<_>>>()?
                .into_iter()
                .max_by_key(|(id, _)| *id);
            if latest_runs.is_empty() && (app_id.is_some() || latest_status.is_none()) {
                return Err(refused(format!(
                    "required check {} has not passed for its required app",
                    required.context
                )));
            }
            for (_, run) in latest_runs.values() {
                if run["head_sha"].as_str() != Some(&request.head_sha)
                    || run["status"].as_str() != Some("completed")
                    || run["conclusion"].as_str() != Some("success")
                {
                    return Err(refused(format!(
                        "required check {} is missing, pending or unsuccessful",
                        required.context
                    )));
                }
            }
            // GitHub requires BOTH when a check and a commit status share a name.
            if latest_status.is_some_and(|(_, status)| status["state"].as_str() != Some("success"))
            {
                return Err(refused(format!(
                    "required status {} is pending or unsuccessful",
                    required.context
                )));
            }
        }
        Ok(())
    }
}

fn api(worktree: &Path, endpoint: &str, paginate: bool) -> io::Result<Value> {
    let mut args = vec!["api", endpoint];
    if paginate {
        args.extend(["--paginate", "--slurp"]);
    }
    let result = super::gh::run_gh_in("gh api CI delivery evidence", Some(worktree), args)?;
    if !result.success() {
        return Err(refused(format!(
            "canonical GitHub read failed: {}",
            result.stderr.trim()
        )));
    }
    serde_json::from_str(&result.stdout).map_err(io::Error::other)
}

fn ref_segment(value: &str) -> String {
    value
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || b"-_.".contains(&byte) {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

fn array(value: &Value) -> io::Result<&Vec<Value>> {
    value
        .as_array()
        .ok_or_else(|| refused("canonical GitHub response is incomplete"))
}

/// All facts come from the configured repository, never from operation params.
pub(crate) fn fetch(
    worktree: &Path,
    repository: &str,
    base: &str,
    head: &str,
) -> io::Result<CiSnapshot> {
    for branch in [base, head] {
        git(worktree, &["check-ref-format", "--branch", branch])?;
    }
    let repo = api(worktree, &format!("repos/{repository}"), false)?;
    if repo["full_name"].as_str() != Some(repository) {
        return Err(refused("canonical repository identity changed"));
    }
    let repository_id = repo["id"]
        .as_u64()
        .ok_or_else(|| refused("repository id is unknown"))?;
    let branch = |name: &str| {
        api(
            worktree,
            &format!("repos/{repository}/branches/{}", ref_segment(name)),
            false,
        )
    };
    let base_branch = branch(base)?;
    let head_branch = branch(head)?;
    let sha = |branch: &Value| {
        branch["commit"]["sha"]
            .as_str()
            .filter(|sha| valid_sha(sha))
            .map(str::to_string)
            .ok_or_else(|| refused("remote branch SHA is unreadable"))
    };
    let base_sha = sha(&base_branch)?;
    let head_sha = sha(&head_branch)?;
    let protection = api(
        worktree,
        &format!(
            "repos/{repository}/branches/{}/protection",
            ref_segment(base)
        ),
        false,
    )?;
    let rule_pages = api(
        worktree,
        &format!("repos/{repository}/rules/branches/{}", ref_segment(base)),
        true,
    )?;
    let mut rules = Vec::new();
    for page in array(&rule_pages)? {
        rules.extend(array(page)?.iter().cloned());
    }
    let mut required_checks = Vec::new();
    let mut strict = false;
    if let Some(policy) = protection
        .get("required_status_checks")
        .filter(|value| !value.is_null())
    {
        strict = policy["strict"]
            .as_bool()
            .ok_or_else(|| refused("strict check policy is unknown"))?;
        for check in array(&policy["checks"])? {
            required_checks.push(RequiredCheck {
                context: check["context"]
                    .as_str()
                    .ok_or_else(|| refused("required context is unreadable"))?
                    .into(),
                app_id: check["app_id"].as_i64().filter(|id| *id >= 0),
            });
        }
        for context in array(&policy["contexts"])? {
            let context = context
                .as_str()
                .ok_or_else(|| refused("required context is unreadable"))?;
            if !required_checks.iter().any(|check| check.context == context) {
                required_checks.push(RequiredCheck {
                    context: context.into(),
                    app_id: None,
                });
            }
        }
    }
    for rule in &rules {
        if rule["type"].as_str() != Some("required_status_checks") {
            continue;
        }
        let parameters = &rule["parameters"];
        strict |= parameters["strict_required_status_checks_policy"]
            .as_bool()
            .unwrap_or(true);
        for check in array(&parameters["required_status_checks"])? {
            let required = RequiredCheck {
                context: check["context"]
                    .as_str()
                    .ok_or_else(|| refused("ruleset context is unreadable"))?
                    .into(),
                app_id: check["integration_id"].as_i64().filter(|id| *id >= 0),
            };
            if !required_checks.contains(&required) {
                required_checks.push(required);
            }
        }
    }
    let check_pages = api(
        worktree,
        &format!("repos/{repository}/commits/{head_sha}/check-runs?filter=latest&per_page=100"),
        true,
    )?;
    let mut check_runs = Vec::new();
    for page in array(&check_pages)? {
        check_runs.extend(array(&page["check_runs"])?.iter().cloned());
    }
    let status_pages = api(
        worktree,
        &format!("repos/{repository}/commits/{head_sha}/statuses?per_page=100"),
        true,
    )?;
    let mut statuses = Vec::new();
    for page in array(&status_pages)? {
        statuses.extend(array(page)?.iter().cloned());
    }
    let comparison = api(
        worktree,
        &format!("repos/{repository}/compare/{base_sha}...{head_sha}"),
        false,
    )?;
    let files = array(&comparison["files"])?;
    // GitHub caps compare's file list at 300. At the cap, UI absence is unprovable.
    if files.len() >= 300 || !matches!(comparison["status"].as_str(), Some("ahead" | "diverged")) {
        return Err(refused(
            "complete deliverable remote source surface is unprovable",
        ));
    }
    let changed_files = remote_changed_files(files)?;
    Ok(CiSnapshot {
        repository: repository.into(),
        repository_id,
        base: base.into(),
        base_sha,
        head: head.into(),
        head_sha,
        policy: serde_json::json!({"protection":protection,"rules":rules}),
        required_checks,
        check_runs,
        statuses,
        changed_files,
        strict,
        behind_by: comparison["behind_by"]
            .as_u64()
            .ok_or_else(|| refused("base ancestry is unknown"))?,
    })
}

fn git(worktree: &Path, args: &[&str]) -> io::Result<String> {
    let output = gwt_core::process::hidden_command("git")
        .args(args)
        .current_dir(worktree)
        .output()?;
    if !output.status.success() {
        return Err(refused(String::from_utf8_lossy(&output.stderr)));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().into())
}

#[derive(Debug)]
enum Actor {
    Owner(gwt_agent::SessionExecutionBinding),
    Pm,
}

fn actor(worktree: &Path, session_id: &str, request: &CiCreateRequest) -> io::Result<Actor> {
    if crate::pm_registry::registered_pm_worktree_authority(worktree, session_id, worktree) {
        return Ok(Actor::Pm);
    }
    let binding = crate::cli::execution_state::snapshot_pr_mutation_execution_binding(
        worktree,
        Some(session_id),
    )?
    .ok_or_else(|| refused("exact durable owning generation or registered PM is required"))?;
    let record = crate::cli::execution_state::load(worktree)?
        .ok_or_else(|| refused("execution is missing"))?;
    if !matches!(
        record.status,
        crate::cli::execution_state::ExecutionControlStatus::Active
            | crate::cli::execution_state::ExecutionControlStatus::Blocked
    ) || crate::cli::delivered_owner::trusted_no_action_for_session(worktree, session_id)
        .is_some()
    {
        return Err(refused(
            "this terminal outcome carries no CI creation authority",
        ));
    }
    let session = gwt_agent::Session::load(
        &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
    )?;
    if session.branch != request.head
        || super::current_branch_name(worktree).as_deref() != Some(&request.head)
        || git(worktree, &["rev-parse", "HEAD"])? != request.head_sha
    {
        return Err(refused(
            "owning Session may nominate only its exact current pushed head",
        ));
    }
    if !crate::cli::verify_derivation::changed_source_paths_since(worktree, "HEAD")
        .map_err(refused)?
        .is_empty()
    {
        return Err(refused(
            "commit and push remaining source before CI delivery",
        ));
    }
    Ok(Actor::Owner(binding))
}

/// What keeps the PM from marking a producer's Draft Ready
/// (pr-lifecycle-monitoring FR-010). What could not be read is never reported
/// as a difference, and neither one grants the authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProducerRefusalKind {
    /// The head names no Issue gwt manages, so no producer can be looked up.
    UnmanagedHead,
    /// The producer, or a fact about it, could not be established.
    Unknown,
    /// The producer was read, and this head is not its own.
    Mismatch,
    /// The producer holds other source than the pull request's head.
    HeadMismatch,
    /// The producer has no verification record that can be read.
    EvidenceMissing,
    /// The producer's verification or permission does not allow Ready.
    EvidenceRefused,
}

#[derive(Debug)]
struct ProducerRefusal {
    kind: ProducerRefusalKind,
    reason: String,
}

impl ProducerRefusal {
    fn new(kind: ProducerRefusalKind, reason: impl std::fmt::Display) -> Self {
        Self {
            kind,
            reason: reason.to_string(),
        }
    }

    fn unknown(reason: impl std::fmt::Display) -> Self {
        Self::new(ProducerRefusalKind::Unknown, reason)
    }

    fn evidence(reason: impl std::fmt::Display) -> Self {
        Self::new(ProducerRefusalKind::EvidenceRefused, reason)
    }

    /// The `blocker` of the `pr.list` row.
    fn code(&self) -> &'static str {
        match self.kind {
            ProducerRefusalKind::UnmanagedHead => "producer_unmanaged_head",
            ProducerRefusalKind::Unknown => "producer_unknown",
            ProducerRefusalKind::Mismatch => "producer_mismatch",
            ProducerRefusalKind::HeadMismatch => "producer_head_mismatch",
            ProducerRefusalKind::EvidenceMissing => "producer_evidence_missing",
            ProducerRefusalKind::EvidenceRefused => "producer_evidence_refused",
        }
    }

    /// The reason and who can go on, the same text in `pr.list` and `pr.ready`.
    fn told(&self, head: &str) -> String {
        let recovery = match self.kind {
            ProducerRefusalKind::UnmanagedHead
            | ProducerRefusalKind::Unknown
            | ProducerRefusalKind::Mismatch => format!(
                "The owning Session of `{head}` runs verify.plan, verify.run and pr.ready from its own worktree; if that Session is gone, report it once and let a person decide"
            ),
            ProducerRefusalKind::HeadMismatch => format!(
                "The owning Session of `{head}` commits and pushes its source, then runs verify.plan and verify.run on that head"
            ),
            ProducerRefusalKind::EvidenceMissing | ProducerRefusalKind::EvidenceRefused => format!(
                "The owning Session of `{head}` settles this and runs verify.plan and verify.run on the pushed head"
            ),
        };
        format!(
            "{}. {recovery}. Do not repeat pr.ready until pr.list names it for this row.",
            self.reason.trim_end().trim_end_matches('.')
        )
    }
}

impl From<ProducerRefusal> for io::Error {
    fn from(refusal: ProducerRefusal) -> Self {
        refused(refusal.reason)
    }
}

type ProducerContext = (PathBuf, Option<String>, Option<u64>);

fn target_context(
    worktree: &Path,
    actor: &Actor,
    request: &CiCreateRequest,
) -> Result<ProducerContext, ProducerRefusal> {
    use ProducerRefusalKind::{HeadMismatch, Mismatch, UnmanagedHead};
    let owner = match actor {
        Actor::Owner(binding) => Some(binding.owner_number),
        Actor::Pm => request
            .head
            .strip_prefix("work/issue-")
            .or_else(|| request.head.strip_prefix("issue-"))
            .and_then(|number| number.parse().ok()),
    };
    let target = if matches!(actor, Actor::Pm) {
        const UNPROVEN: &str =
            "PM nomination requires a provable managed Issue head and producing holder";
        let number = owner.ok_or_else(|| ProducerRefusal::new(UnmanagedHead, UNPROVEN))?;
        crate::cli::execution_state::diagnose_owner(
            worktree,
            crate::cli::execution_state::ExecutionOwnerKey {
                kind: crate::cli::execution_state::ExecutionOwnerKind::Issue,
                number,
            },
        )
        .holder_worktree
        .map(PathBuf::from)
        .ok_or_else(|| ProducerRefusal::unknown(UNPROVEN))?
    } else {
        worktree.to_path_buf()
    };
    let record = crate::cli::execution_state::load(&target)
        .map_err(ProducerRefusal::unknown)?
        .ok_or_else(|| ProducerRefusal::unknown("producing execution is unknown"))?;
    if !crate::cli::execution_state::integrity_ok(&record) || Some(record.owner_number) != owner {
        return Err(ProducerRefusal::new(
            Mismatch,
            "producing owner is inconsistent",
        ));
    }
    let session = gwt_agent::Session::load(
        &gwt_core::paths::gwt_sessions_dir().join(format!("{}.toml", record.primary_session_id)),
    )
    .map_err(ProducerRefusal::unknown)?;
    let target_canonical = dunce::canonicalize(&target).map_err(ProducerRefusal::unknown)?;
    if session.branch != request.head
        || dunce::canonicalize(&session.worktree_path).ok().as_ref() != Some(&target_canonical)
        || crate::cli::delivered_owner::trusted_no_action_for_session(
            &target,
            &record.primary_session_id,
        )
        .is_some()
    {
        return Err(ProducerRefusal::new(
            Mismatch,
            "nominated head does not match its producing Session",
        ));
    }
    let session = Some(record.primary_session_id);
    let branch = super::current_branch_name(&target).ok_or_else(|| {
        ProducerRefusal::unknown("the branch of the producing worktree could not be read")
    })?;
    if branch != request.head
        || git(&target, &["rev-parse", "HEAD"]).map_err(ProducerRefusal::unknown)?
            != request.head_sha
        || !crate::cli::verify_derivation::changed_source_paths_since(&target, "HEAD")
            .map_err(ProducerRefusal::unknown)?
            .is_empty()
    {
        return Err(ProducerRefusal::new(
            HeadMismatch,
            "nominated producing worktree must match the complete pushed head",
        ));
    }
    Ok((target, session, owner))
}

/// Paths the remote compare changed, both endpoints of a rename included.
/// Issue #7305 (#5954): a byte-identical rename between UI paths changes no
/// rendered surface, so it is left out; any other rename keeps both paths.
fn remote_changed_files(files: &[Value]) -> io::Result<Vec<String>> {
    let mut changed_files = Vec::new();
    for file in files {
        let filename = file["filename"]
            .as_str()
            .ok_or_else(|| refused("remote filename is unreadable"))?;
        let previous = file["previous_filename"].as_str();
        let unchanged_ui_move = file["status"].as_str() == Some("renamed")
            && file["changes"].as_u64() == Some(0)
            && previous.is_some_and(|previous| {
                crate::cli::verify_derivation::is_unchanged_ui_move(previous, filename)
            });
        if unchanged_ui_move {
            continue;
        }
        changed_files.push(filename.into());
        if let Some(previous) = previous {
            changed_files.push(previous.into());
        }
    }
    Ok(changed_files)
}

fn unchanged_gates(
    worktree: &Path,
    actor: &Actor,
    request: &CiCreateRequest,
    snapshot: &CiSnapshot,
) -> io::Result<()> {
    let (target, target_session, owner) = target_context(worktree, actor, request)?;
    if let Some(refusal) =
        crate::cli::permission_readiness::settlement_refusal(&target).or_else(|| {
            owner.and_then(|owner| {
                crate::cli::permission_readiness::owner_settlement_refusal(worktree, owner)
            })
        })
    {
        return Err(refused(refusal));
    }
    for result in gwt_git::pr_status::user_verification_results(&request.body) {
        if let Some(reason) = crate::cli::verification_record::autonomous_confirmation_refusal(
            target_session.as_deref(),
            result,
        ) {
            return Err(refused(reason));
        }
    }
    if let Some(reason) = super::user_verification_rejection(&request.body) {
        return Err(refused(reason));
    }
    if let Some(session_id) = &target_session {
        if let Some(reason) = crate::cli::action_obligation::open_obligation_refusal(
            &target,
            session_id,
            &[crate::cli::action_obligation::ObligationKind::Pr],
        ) {
            return Err(refused(reason));
        }
    }
    if snapshot
        .changed_files
        .iter()
        .any(|path| crate::cli::verify_derivation::is_ui_surface_path(path))
    {
        let record = crate::cli::verification_record::load(&target)?.ok_or_else(|| {
            refused(
                "UI changes require existing exact-head measured dark/light browser E2E evidence",
            )
        })?;
        let session_id = target_session
            .as_deref()
            .ok_or_else(|| refused("UI producing Session is unknown"))?;
        if record.verified_head.as_deref() != Some(&request.head_sha)
            || !record.headed_e2e_passed()
            || crate::cli::verification_record::evaluate_evidence(&target, session_id, owner)
                != crate::cli::verification_record::EvidenceStatus::Fresh
        {
            return Err(refused(
                "UI changes require fresh exact-head measured dark/light browser E2E evidence",
            ));
        }
        if !request.body.lines().any(|line| {
            line.trim().trim_start_matches(['-', '*', ' ']) == "Agent Visual Check: pass"
        }) {
            return Err(refused("UI delivery requires Agent Visual Check: pass"));
        }
    }
    Ok(())
}

/// Why a pull request is not marked ready while its review is unfinished
/// (managed-hooks-v2 FR-263): a remark nobody resolved, also an outdated one,
/// or review threads that could not be read.
pub(super) fn open_review_refusal(number: u64, open_threads: Option<usize>) -> Option<String> {
    match open_threads {
        Some(0) => None,
        Some(open) => Some(format!(
            "pull request #{number} has {open} unresolved review thread(s). Read them with \
             pr.review_threads, answer and resolve each one, then retry"
        )),
        None => Some(format!(
            "the review threads of pull request #{number} could not be read, so gwt cannot tell \
             whether a remark is still open. Retry when GitHub answers"
        )),
    }
}

/// What `pr.ready` by the PM rests on.
struct ProducerProof {
    target: PathBuf,
    session: String,
    owner: Option<u64>,
    record: crate::cli::verification_record::VerificationRunRecord,
    adjudications: Vec<crate::cli::verification_record::VerificationAdjudicationRef>,
}

/// The producer's own permission and obligations, read again at dispatch.
fn producer_permission(
    worktree: &Path,
    target: &Path,
    session: &str,
    owner: Option<u64>,
) -> Result<(), ProducerRefusal> {
    crate::cli::permission_readiness::settlement_refusal(target)
        .or_else(|| {
            owner.and_then(|owner| {
                crate::cli::permission_readiness::owner_settlement_refusal(worktree, owner)
            })
        })
        .or_else(|| {
            crate::cli::action_obligation::open_obligation_refusal(
                target,
                session,
                &[crate::cli::action_obligation::ObligationKind::Pr],
            )
        })
        .map_or(Ok(()), |reason| Err(ProducerRefusal::evidence(reason)))
}

/// The one decision whether the PM may mark this head Ready for its producer
/// (pr-lifecycle-monitoring FR-010). `pr.ready` acts on it and `pr.list` offers
/// `pr.ready` by it, so the two cannot disagree. It only reads.
fn prove_producer(
    worktree: &Path,
    request: &CiCreateRequest,
) -> Result<ProducerProof, ProducerRefusal> {
    use crate::cli::verification_record as verification;
    let (target, session, owner) = target_context(worktree, &Actor::Pm, request)?;
    let session =
        session.ok_or_else(|| ProducerRefusal::unknown("producing Session is unknown"))?;
    producer_permission(worktree, &target, &session, owner)?;
    for value in gwt_git::pr_status::user_verification_results(&request.body) {
        if let Some(reason) = verification::autonomous_confirmation_refusal(Some(&session), value) {
            return Err(ProducerRefusal::evidence(reason));
        }
    }
    let missing =
        |reason: String| ProducerRefusal::new(ProducerRefusalKind::EvidenceMissing, reason);
    let stored = verification::load(&target)
        .map_err(|error| missing(format!("producing verification is unreadable: {error}")))?
        .ok_or_else(|| missing("producing verification is missing".to_string()))?;
    let record = super::ready_verification(&target, Some(&session), &request.body, true)
        .map_err(ProducerRefusal::evidence)?
        .unwrap_or(stored);
    if record.owner_number != owner
        || record.session_id != session
        || record.verified_head.as_deref() != Some(&request.head_sha)
    {
        return Err(ProducerRefusal::evidence(
            "producing verification does not match the owner, Session and current PR head",
        ));
    }
    let adjudications = verification::evaluate_pr_ready_evidence(&target, &session, owner)
        .map_err(|status| ProducerRefusal::evidence(status.describe()))?;
    Ok(ProducerProof {
        target,
        session,
        owner,
        record,
        adjudications,
    })
}

/// Take `pr.ready` off the `pr.list` rows it would refuse. The class stays:
/// it says the checks and the review are done, not who may act on them.
pub(super) fn withhold_unproven_ready(worktree: &Path, items: &mut [gwt_git::PrInventoryItem]) {
    for item in items
        .iter_mut()
        .filter(|item| item.default_action_operation.as_deref() == Some("pr.ready"))
    {
        let refusal = if item.is_cross_repository == Some(true) {
            ProducerRefusal::new(
                ProducerRefusalKind::UnmanagedHead,
                "the head is in another repository",
            )
        } else if let Some(head_sha) = item.head_sha.clone() {
            let request = CiCreateRequest {
                base: item.base_ref_name.clone(),
                head: item.head_ref_name.clone(),
                head_sha,
                title: item.title.clone(),
                body: item.body.clone(),
                labels: Vec::new(),
            };
            match prove_producer(worktree, &request) {
                Ok(_) => continue,
                Err(refusal) => refusal,
            }
        } else {
            ProducerRefusal::unknown("the head commit of the pull request is unknown")
        };
        item.default_action = format!("leave as Draft: {}", refusal.code());
        item.default_action_executable = false;
        item.default_action_operation = None;
        item.blocker = Some(refusal.code().to_string());
        item.fallback = Some(refusal.told(&item.head_ref_name));
    }
}

/// Ready is a metadata operation the registered PM may perform for a producer.
/// Its evidence stays attached to the producing Session, never the PM's own
/// worktree. CI and review policy continue to gate merging after promotion.
pub(super) fn ready_by_pm<E: crate::cli::CliEnv>(
    env: &mut E,
    number: u64,
    out: &mut String,
) -> Option<i32> {
    use crate::cli::verification_record as verification;
    let worktree = gwt_core::paths::resolve_current_worktree_root(env.repo_path());
    let pm_session = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV).ok()?;
    if !crate::pm_registry::registered_pm_worktree_authority(&worktree, &pm_session, &worktree) {
        return None;
    }
    let result = (|| -> io::Result<gwt_git::PrStatus> {
        let snapshot = env.fetch_completion_pr(number)?;
        let fields = &snapshot.inventory;
        if snapshot.state != gwt_git::pr_status::PrState::Open
            || fields.number != number
            || !fields.is_draft
            || fields.is_cross_repository == Some(true)
        {
            return Err(refused(
                "PM Ready requires an existing open Draft in this repository",
            ));
        }
        if let Some(reason) = open_review_refusal(
            number,
            fields.unresolved_review_threads.map(|open| open as usize),
        ) {
            return Err(refused(reason));
        }
        let request = CiCreateRequest {
            base: fields.base_ref_name.clone(),
            head: fields.head_ref_name.clone(),
            head_sha: snapshot.head_sha.clone(),
            title: fields.title.clone(),
            body: fields.body.clone(),
            labels: Vec::new(),
        };
        let ProducerProof {
            target,
            session: producing_session,
            owner,
            record,
            adjudications,
        } = match prove_producer(&worktree, &request) {
            Ok(proof) => proof,
            Err(refusal) => return Err(refused(refusal.told(&request.head))),
        };
        let hidden = env.hidden_in_change(&request.base, &request.head_sha)?;
        if let Some(reason) = super::hidden_characters::refusal(
            &worktree,
            &super::hidden_characters::Asked {
                branch: &request.head,
                issue: owner,
                session: Some(&producing_session),
            },
            &hidden,
        )? {
            return Err(refused(reason));
        }
        if !record.quarantined_failures.is_empty() {
            verification::validate_current_quarantine_references(env, &record, Some(number))
                .map_err(refused)?;
        }
        let guard = super::VerificationMutationGuard {
            session_id: producing_session.clone(),
            owner_number: owner,
            record_id: record.record_id.clone(),
            run_hash: record.content_hash.clone(),
            plan_hash: record.verification_plan_hash.clone(),
            allow_ready_adjudication: true,
            completion: None,
        };
        super::dispatch_pr_mutation(None, Some((&target, &guard)), || {
            if !crate::pm_registry::registered_pm_worktree_authority(
                &worktree,
                &pm_session,
                &worktree,
            ) {
                return Err(refused(
                    "registered PM authority changed before Ready dispatch",
                ));
            }
            producer_permission(&worktree, &target, &producing_session, owner)?;
            let fresh = env.fetch_completion_pr(number)?;
            if fresh.state != snapshot.state
                || !fresh.inventory.is_draft
                || fresh.head_sha != request.head_sha
                || fresh.inventory.base_ref_name != request.base
                || fresh.inventory.head_ref_name != request.head
                || fresh.inventory.body != request.body
                || target_context(&worktree, &Actor::Pm, &request)?
                    != (target.clone(), Some(producing_session.clone()), owner)
            {
                return Err(refused(
                    "producing owner or PR head/body changed before Ready dispatch",
                ));
            }
            if !adjudications.is_empty() {
                env.comment_on_pr(
                    number,
                    &super::verification_adjudication_note(&adjudications),
                )?;
            }
            if !crate::pm_registry::registered_pm_worktree_authority(
                &worktree,
                &pm_session,
                &worktree,
            ) {
                return Err(refused(
                    "registered PM authority changed before Ready dispatch",
                ));
            }
            producer_permission(&worktree, &target, &producing_session, owner)?;
            env.mark_pr_ready(number)
        })
    })();
    Some(match result {
        Ok(pr) => {
            out.push_str(&format!("marked pull request #{number} ready for review using its producing Session's verification\n"));
            super::render_pr(out, &pr);
            0
        }
        Err(error) => {
            out.push_str(&format!("PM Ready refused: {error}\n"));
            2
        }
    })
}

pub(super) fn run<E: crate::cli::CliEnv>(
    env: &mut E,
    request: CiCreateRequest,
    out: &mut String,
) -> Result<i32, gwt_github::SpecOpsError> {
    match create(env, &request) {
        Ok((pr, audit)) => {
            super::render_pr(out, &pr);
            out.push_str(&format!(
                "CI delivery audit: {audit}; execution and local verification unchanged\n"
            ));
            for warning in crate::cli::operation_warnings::snapshot() {
                out.push_str(&format!("warning: {}\n", warning.message));
            }
            Ok(0)
        }
        Err(error) => {
            out.push_str(&format!(
                "{error}. No Draft fallback or local PASS is authorized.\n"
            ));
            Ok(2)
        }
    }
}

fn create<E: crate::cli::CliEnv>(
    env: &mut E,
    request: &CiCreateRequest,
) -> io::Result<(gwt_git::PrStatus, String)> {
    let worktree = gwt_core::paths::resolve_current_worktree_root(env.repo_path());
    let session_id = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV).map_err(refused)?;
    let authority = actor(&worktree, &session_id, request)?;
    let snapshot = env.fetch_ci_delivery_snapshot(&request.base, &request.head)?;
    snapshot.validate(request)?;
    unchanged_gates(&worktree, &authority, request, &snapshot)?;
    let (_, producing_session_id, _) = target_context(&worktree, &authority, request)?;
    let producing_session = producing_session_id
        .as_ref()
        .map(|id| {
            gwt_agent::Session::load(
                &gwt_core::paths::gwt_sessions_dir().join(format!("{id}.toml")),
            )
        })
        .transpose()?;
    let hidden = env.hidden_in_change(&snapshot.base_sha, &snapshot.head_sha)?;
    if let Some(reason) = super::hidden_characters::refusal(
        &worktree,
        &super::hidden_characters::Asked {
            branch: &request.head,
            issue: producing_session
                .as_ref()
                .and_then(|session| session.linked_issue_number),
            session: Some(&session_id),
        },
        &hidden,
    )? {
        return Err(refused(reason));
    }
    // Never acquire the worktree-global write lease beneath owner/Session
    // leases: activation acquires global -> owner. Audit outside that boundary.
    let audit_id = uuid::Uuid::new_v4().to_string();
    let file = format!("pr-ci-delivery-{audit_id}.json");
    let audit = serde_json::json!({"schema_version":1,"audit_id":audit_id,
        "created_at":gwt_core::timestamp::UtcTimestamp::now(),"session_id":session_id,"actor":format!("{authority:?}"),
        "evidence":snapshot,"execution_hash":crate::cli::execution_state::load(&worktree)?.map(|record| record.content_hash),
        "local_verification_hash":crate::cli::verification_record::load(&worktree)?.map(|record| record.content_hash.clone())});
    crate::cli::trusted_store::write_with_readback(
        &worktree,
        &file,
        &serde_json::to_vec_pretty(&audit)?,
    )?;
    // pr-management FR-007: what the agent whose work this is decided by itself.
    let issue = producing_session
        .as_ref()
        .and_then(|session| session.linked_issue_number);
    let (own_body, own_decisions) = super::with_own_decisions(
        env.repo_path(),
        producing_session.as_ref(),
        issue,
        request.body.clone(),
    );
    let body = format!("{}\n\n<!-- gwt-ci-delivery:{audit_id} head:{} -->\nCI delivery evidence: mandatory GitHub checks passed for `{}` at `{}`. This admits Ready creation only; it does not claim local verification PASS or reopen the execution.\n", own_body.trim_end(), request.head_sha, request.head, request.head_sha);
    let body = crate::session_launch::with_named_pr_author(&body, producing_session.as_ref())?;
    let mut dispatch = || -> io::Result<gwt_git::PrStatus> {
        actor(&worktree, &session_id, request)?;
        let fresh = env.fetch_ci_delivery_snapshot(&request.base, &request.head)?;
        fresh.validate(request)?;
        if fresh != snapshot {
            return Err(refused(
                "repository, refs, policy or check evidence changed; fetch fresh CI evidence",
            ));
        }
        unchanged_gates(&worktree, &authority, request, &fresh)?;
        env.create_pr(
            &request.base,
            Some(&request.head),
            &crate::process::public_text(&request.title)?,
            &body,
            &request.labels,
            false,
        )
    };
    let result = match &authority {
        Actor::Owner(binding) => {
            crate::cli::execution_state::with_current_ci_pr_creation_binding_lease(
                &gwt_core::paths::gwt_sessions_dir(),
                binding,
                dispatch,
            )
            .and_then(|result| {
                result.ok_or_else(|| refused("owning generation changed before dispatch"))
            })
            .and_then(|result| result)
        }
        Actor::Pm => dispatch(),
    };
    if let (Ok(_), Some(issue), Some(said)) = (&result, issue, own_decisions) {
        crate::work_results::record_own_decisions(env.repo_path(), issue, said);
    }
    let observed_head = match &result {
        Ok(pr) => env.fetch_pr_head_sha(pr.number),
        Err(_) => Ok(None),
    };
    let outcome = serde_json::json!({"audit_id":audit_id,"created_at":gwt_core::timestamp::UtcTimestamp::now(),
            "pr":result.as_ref().ok(),"error":result.as_ref().err().map(ToString::to_string),
            "observed_head":observed_head.as_ref().ok(),"readback_error":observed_head.as_ref().err().map(ToString::to_string)});
    crate::cli::trusted_store::write_with_readback(
        &worktree,
        &format!("pr-ci-delivery-{audit_id}-result.json"),
        &serde_json::to_vec_pretty(&outcome)?,
    )?;
    let pr = result?;
    if observed_head?.as_deref() != Some(&request.head_sha) || pr.head_ref_name != request.head {
        return Err(refused(format!("PR {} was created but its exact head could not be confirmed; inspect it before delivery", pr.url)));
    }
    if let Some(session) = producing_session.as_ref() {
        if let Err(error) = crate::session_launch::record_named_issue_activity(
            env.client(),
            session,
            crate::session_launch::NamedIssueActivity::PrCreated { number: pr.number },
        ) {
            crate::cli::operation_warnings::push(
                "named_issue_history_recording_skipped",
                format!(
                    "PR #{} was created, but its named Issue history could not be recorded: {error}",
                    pr.number
                ),
            );
        }
    }
    if matches!(authority, Actor::Owner(_)) {
        crate::cli::action_obligation::settle_kinds_best_effort(
            &worktree,
            &session_id,
            &[crate::cli::action_obligation::ObligationKind::Pr],
            "exact GitHub CI Ready creation",
        );
    }
    Ok((pr, audit_id))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use serde_json::json;

    /// Issue #7305 (#5954): GitHub reports a byte-identical move as
    /// `renamed` with zero changes. Between UI paths it is not a UI change;
    /// edited renames and moves out of the UI surface still are.
    #[test]
    fn remote_byte_identical_ui_moves_are_not_ui_changes() {
        let files = vec![
            json!({"filename":"mocks/a.html","previous_filename":"wireframes/a.html","status":"renamed","changes":0}),
            json!({"filename":"styles/globals.css","previous_filename":"app/globals.css","status":"renamed","changes":0}),
            json!({"filename":"crates/gwt/src/lib.rs","status":"modified","changes":3}),
        ];
        assert_eq!(
            remote_changed_files(&files).unwrap(),
            vec!["crates/gwt/src/lib.rs".to_string()]
        );
        let edited = vec![
            json!({"filename":"mocks/b.html","previous_filename":"wireframes/b.html","status":"renamed","changes":2}),
        ];
        assert_eq!(remote_changed_files(&edited).unwrap().len(), 2);
        let archived = vec![
            json!({"filename":"archive/c.txt","previous_filename":"wireframes/c.html","status":"renamed","changes":0}),
        ];
        assert_eq!(
            remote_changed_files(&archived).unwrap(),
            vec!["archive/c.txt".to_string(), "wireframes/c.html".to_string()]
        );
    }

    pub(in crate::cli::pr) fn request() -> CiCreateRequest {
        CiCreateRequest {
            base: "develop".into(), head: "work/issue-4214".into(),
            head_sha: "a".repeat(40), title: "fix: delivery".into(),
            body: "User Verification Result: n/a (autonomous)\nAgent Visual Check: n/a (no UI surface)".into(),
            labels: vec![],
        }
    }

    pub(in crate::cli::pr) fn snapshot() -> CiSnapshot {
        CiSnapshot {
            repository: "akiojin/gwt".into(),
            repository_id: 1,
            base: "develop".into(),
            base_sha: "b".repeat(40),
            head: "work/issue-4214".into(),
            head_sha: "a".repeat(40),
            policy: json!({"required_status_checks":{"strict":false}}),
            required_checks: vec![RequiredCheck {
                context: "Test".into(),
                app_id: Some(15368),
            }],
            check_runs: vec![json!({"id":1,"name":"Test","app":{"id":15368},
                "head_sha":"a".repeat(40),"status":"completed","conclusion":"success"})],
            statuses: vec![],
            changed_files: vec!["crates/gwt/src/cli/pr/mod.rs".into()],
            strict: false,
            behind_by: 0,
        }
    }

    #[test]
    fn exact_required_ci_pass_is_accepted_without_local_verification() {
        snapshot()
            .validate(&request())
            .expect("canonical exact-head required CI PASS");
    }

    #[test]
    fn ci_delivery_rejects_missing_pending_failed_skipped_or_foreign_checks() {
        let request = request();
        let mut missing = snapshot();
        missing.check_runs.clear();
        assert!(missing.validate(&request).is_err());
        for conclusion in ["failure", "skipped", "neutral", "cancelled"] {
            let mut failed = snapshot();
            failed.check_runs[0]["conclusion"] = json!(conclusion);
            assert!(failed.validate(&request).is_err());
        }
        let mut pending = snapshot();
        pending.check_runs[0]["status"] = json!("in_progress");
        assert!(pending.validate(&request).is_err());
        let mut foreign = snapshot();
        foreign.check_runs[0]["app"]["id"] = json!(99);
        assert!(foreign.validate(&request).is_err());
        foreign = snapshot();
        foreign.check_runs[0]["head_sha"] = json!("c".repeat(40));
        assert!(foreign.validate(&request).is_err());
    }

    #[test]
    fn ci_delivery_rejects_moved_head_and_latest_failed_retry() {
        let request = request();
        let mut moved = snapshot();
        moved.head_sha = "c".repeat(40);
        assert!(moved.validate(&request).is_err());
        let mut retry = snapshot();
        let mut newer = retry.check_runs[0].clone();
        newer["id"] = json!(2);
        newer["conclusion"] = json!("failure");
        retry.check_runs.push(newer);
        assert!(retry.validate(&request).is_err());
    }

    #[test]
    fn ci_delivery_checks_both_same_named_statuses_and_strict_policy() {
        let request = request();
        let mut snapshot = snapshot();
        snapshot
            .statuses
            .push(json!({"id":1,"context":"Test","state":"pending"}));
        assert!(snapshot.validate(&request).is_err());
        snapshot.statuses[0]["state"] = json!("success");
        snapshot.required_checks[0].app_id = Some(-1);
        snapshot.validate(&request).unwrap();
        snapshot.behind_by = 1;
        snapshot
            .validate(&request)
            .expect("strict=false BEHIND does not require synchronization");
        snapshot.strict = true;
        assert!(snapshot.validate(&request).is_err());
        snapshot.required_checks.clear();
        assert!(snapshot.validate(&request).is_err());
    }
}
