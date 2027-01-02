//! `pr.*` JSON operation family module (SPEC-1942 SC-027 split).
//!
//! - `mod.rs` (this file): argv `parse`, dispatch `run`, render helpers, and
//!   the family `tests` block.
//! - `gh.rs`: every `gh` CLI / graphql wrapper, plus the small response-shape
//!   parsers (`parse_pr_checks_*`, `parse_available_fields`, ...) that exist
//!   solely to interpret gh output.
//! - `types.rs`: the plain `pr.*` response / call shapes, re-exported from
//!   `crate::cli` so existing call sites keep their paths.
//!
//! All `gh.rs` items are re-exported via `pub(super) use gh::*;` so external
//! callers (`cli::env`, `cli::run`, `cli::tests`) keep accessing them via
//! `super::pr::name` / `crate::cli::pr::name` exactly as before.

pub(crate) mod ci_delivery;
mod gh;
pub(crate) mod head_check;
pub(crate) mod hidden_characters;
mod review_target;
pub(crate) mod types;

#[allow(unused_imports)]
pub(super) use gh::{
    close_pr_via_gh, comment_on_pr_via_gh, convert_pr_to_draft_via_gh, create_pr_via_gh,
    edit_or_create_repo_guard, edit_pr_via_gh, extract_pr_url,
    fetch_completion_pr_candidates_via_gh, fetch_current_pr_via_gh, fetch_pr_checks_via_gh,
    fetch_pr_head_sha_via_gh, fetch_pr_head_via_gh, fetch_pr_quarantine_context_via_gh,
    fetch_pr_review_thread_state_via_gh, fetch_pr_review_threads_via_gh, fetch_pr_reviews_via_gh,
    mark_pr_ready_via_gh, number_is_issue_via_gh, parse_available_fields,
    parse_github_remote_url as parse_pr_remote_url, parse_pr_checks_items_json,
    parse_pr_checks_items_response, parse_pr_number_from_url, probe_github_rate_limit_via_gh,
    reply_and_resolve_pr_review_threads_via_gh, require_complete_candidate_page,
    resolve_pr_fork_url_via_gh,
    review_thread_has_comment_body, should_reply_to_review_thread, should_resolve_review_thread,
    update_branch_failure_is_conflict, update_pr_branch_via_gh,
};

use gwt_git::PrStatus;
use gwt_github::SpecOpsError;

use crate::{
    cli::{CliEnv, CliParseError, PrChecksSummary, PrCommand, PrReview, PrReviewThread},
    own_decisions::Said,
};

/// Durable top-level PR comment used by the typed quarantine gate.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PrQuarantineComment {
    pub id: u64,
    pub body: String,
}

/// Strict current PR body/comment snapshot used by conditional verification.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PrQuarantineContext {
    pub number: u64,
    pub body: String,
    pub comments: Vec<PrQuarantineComment>,
}

/// Everything `pr.view` compares, from one read of the PR.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrHeadRead {
    pub body: String,
    pub head_sha: Option<String>,
    pub base_ref_name: Option<String>,
    /// `owner/repo` of the head branch while the PR is open. A closed PR may
    /// have been followed by another one of the same branch.
    pub open_head_repository: Option<String>,
}

pub(super) const DRAFT_PR_REFUSAL: &str =
    "Draft PRs are prohibited. Create a verified Ready PR; use `pr.ready` for an existing Draft.";

pub(super) fn parse(args: &[String]) -> Result<PrCommand, CliParseError> {
    let mut it = args.iter().peekable();
    match it.next().map(String::as_str) {
        Some("current") => {
            super::ensure_no_remaining_args(it)?;
            Ok(PrCommand::Current)
        }
        Some("head-check") => {
            let base = it.next().ok_or(CliParseError::MissingFlag("base"))?.clone();
            let head = it.next().cloned();
            super::ensure_no_remaining_args(it)?;
            Ok(PrCommand::HeadCheck { base, head })
        }
        Some("list") => parse_pr_list_args(it.collect::<Vec<_>>().as_slice()),
        Some("create") => parse_pr_create_args(it.collect::<Vec<_>>().as_slice()),
        Some("edit") => parse_pr_edit_args(it.collect::<Vec<_>>().as_slice()),
        Some("close") => {
            let number = super::parse_required_number(it.next())?;
            let comment = match it.next().map(String::as_str) {
                None => None,
                Some("--comment") => Some(
                    it.next()
                        .ok_or(CliParseError::MissingFlag("--comment"))?
                        .clone(),
                ),
                Some(other) => return Err(CliParseError::UnknownSubcommand(other.to_string())),
            };
            super::ensure_no_remaining_args(it)?;
            Ok(PrCommand::Close { number, comment })
        }
        Some("view") => {
            let number = super::parse_required_number(it.next())?;
            super::ensure_no_remaining_args(it)?;
            Ok(PrCommand::View { number })
        }
        Some("ready") => {
            let number = super::parse_required_number(it.next())?;
            super::ensure_no_remaining_args(it)?;
            Ok(PrCommand::Ready { number })
        }
        Some("update-branch") => {
            let number = super::parse_required_number(it.next())?;
            super::ensure_no_remaining_args(it)?;
            Ok(PrCommand::UpdateBranch { number })
        }
        Some("comment") => {
            let number = super::parse_required_number(it.next())?;
            super::expect_flag(it.next(), "-f")?;
            let file = it.next().ok_or(CliParseError::MissingFlag("-f"))?.clone();
            super::ensure_no_remaining_args(it)?;
            Ok(PrCommand::Comment { number, file })
        }
        Some("reviews") => {
            let number = super::parse_required_number(it.next())?;
            super::ensure_no_remaining_args(it)?;
            Ok(PrCommand::Reviews { number })
        }
        Some("review-threads") => match it.next().map(String::as_str) {
            Some("reply-and-resolve") => {
                let number = super::parse_required_number(it.next())?;
                super::expect_flag(it.next(), "-f")?;
                let file = it.next().ok_or(CliParseError::MissingFlag("-f"))?.clone();
                super::ensure_no_remaining_args(it)?;
                Ok(PrCommand::ReviewThreadsReplyAndResolve { number, file })
            }
            Some(number_arg) => {
                let number = number_arg
                    .parse()
                    .map_err(|_| CliParseError::InvalidNumber(number_arg.to_string()))?;
                super::ensure_no_remaining_args(it)?;
                Ok(PrCommand::ReviewThreads { number })
            }
            None => Err(CliParseError::Usage),
        },
        Some("checks") => {
            let number = super::parse_required_number(it.next())?;
            super::ensure_no_remaining_args(it)?;
            Ok(PrCommand::Checks { number })
        }
        Some(other) => Err(CliParseError::UnknownSubcommand(other.to_string())),
        None => Err(CliParseError::Usage),
    }
}

#[derive(Clone)]
struct VerificationMutationGuard {
    session_id: String,
    owner_number: Option<u64>,
    record_id: String,
    run_hash: String,
    plan_hash: String,
    allow_ready_adjudication: bool,
    completion: Option<crate::cli::execution_state::ExecutionCompletionEvidence>,
}

fn dispatch_pr_mutation<T>(
    expected: Option<&gwt_agent::SessionExecutionBinding>,
    verification_guard: Option<(&std::path::Path, &VerificationMutationGuard)>,
    operation: impl FnOnce() -> std::io::Result<T>,
) -> std::io::Result<T> {
    if let Some((worktree, guard)) = verification_guard {
        return crate::cli::trusted_store::with_write_lease(worktree, || {
            let current = crate::cli::verification_record::load(worktree)?.ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "PR mutation refused: typed quarantine verification record disappeared before external dispatch",
                )
            })?;
            if current.content_hash.is_empty()
                || current.record_id != guard.record_id
                || current.content_hash != guard.run_hash
                || current.verification_plan_hash != guard.plan_hash
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "PR mutation refused: typed quarantine verification evidence changed before external dispatch; revalidate the current record and PR marker",
                ));
            }
            let plan = crate::cli::verification_record::load_plan(worktree)?;
            let status = if let Some(completion) = &guard.completion {
                let owner_number = guard.owner_number.ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "PR mutation refused: completed verification guard has no owner Issue",
                    )
                })?;
                crate::cli::verification_record::validate_completion_evidence_snapshot(
                    worktree,
                    &guard.session_id,
                    owner_number,
                    completion,
                )
                .map(|_| {
                    if completion.used_typed_quarantine {
                        crate::cli::verification_record::EvidenceStatus::FreshWithQuarantine
                    } else {
                        crate::cli::verification_record::EvidenceStatus::Fresh
                    }
                })
            } else if guard.allow_ready_adjudication {
                crate::cli::verification_record::evaluate_pr_ready_evidence(
                    worktree,
                    &guard.session_id,
                    guard.owner_number,
                )
                .map(|_| {
                    if current.quarantined_failures.is_empty() {
                        crate::cli::verification_record::EvidenceStatus::Fresh
                    } else {
                        crate::cli::verification_record::EvidenceStatus::FreshWithQuarantine
                    }
                })
                .map_err(|status| status.describe().to_string())
            } else {
                Ok(crate::cli::verification_record::evaluate_evidence_snapshot(
                    worktree,
                    &guard.session_id,
                    guard.owner_number,
                    plan.as_ref(),
                    &current,
                ))
            }
            .map_err(|refusal| {
                std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!(
                        "PR mutation refused: typed quarantine verification evidence changed before external dispatch: {refusal}"
                    ),
                )
            })?;
            let expected_status = if guard
                .completion
                .as_ref()
                .map_or(current.quarantined_failures.is_empty(), |completion| {
                    !completion.used_typed_quarantine
                }) {
                crate::cli::verification_record::EvidenceStatus::Fresh
            } else {
                crate::cli::verification_record::EvidenceStatus::FreshWithQuarantine
            };
            if status != expected_status {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!(
                        "PR mutation refused: typed quarantine verification evidence changed before external dispatch: {}",
                        status.describe()
                    ),
                ));
            }
            dispatch_pr_mutation_with_binding(expected, operation)
        });
    }
    dispatch_pr_mutation_with_binding(expected, operation)
}

fn dispatch_pr_mutation_with_binding<T>(
    expected: Option<&gwt_agent::SessionExecutionBinding>,
    operation: impl FnOnce() -> std::io::Result<T>,
) -> std::io::Result<T> {
    let Some(expected) = expected else {
        return operation();
    };
    match crate::cli::execution_state::with_current_pr_mutation_execution_binding_lease(
        &gwt_core::paths::gwt_sessions_dir(),
        expected,
        operation,
    )? {
        Some(result) => result,
        None => Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "PR mutation refused: the owning Session or execution generation changed before external dispatch; retry from the current owning Session",
        )),
    }
}

fn verification_adjudication_note(
    references: &[crate::cli::verification_record::VerificationAdjudicationRef],
) -> String {
    let mut note = String::from(
        "<!-- gwt:verification-adjudication -->\nVerification adjudication applied for this PR handoff.\n\n",
    );
    for reference in references {
        note.push_str(&format!(
            "- Board decision `{}` for `{}`\n",
            reference.board_entry_id, reference.command
        ));
    }
    note.push_str(
        "\nRaw verification results remain failing for completion and obligation gates.\n",
    );
    note
}

/// The text of a new pull request with what its agent decided without asking,
/// or that it did not say so, and what the agent itself said (pr-management
/// FR-007). Only an agent that worked by itself is asked: beside a person
/// there is nothing it had to decide alone. Without the Board nothing is
/// claimed either way.
fn with_own_decisions(
    repo_path: &std::path::Path,
    author: Option<&gwt_agent::Session>,
    issue: Option<u64>,
    body: String,
) -> (String, Option<Said>) {
    let by_itself =
        author.is_some_and(|session| session.launch_route == gwt_agent::LaunchRoute::Autonomous);
    let Some(issue) = issue.filter(|_| by_itself) else {
        return (body, None);
    };
    let said = crate::own_decisions::said_in(&body);
    let recorded = match crate::own_decisions::read(repo_path) {
        Ok(decisions) => decisions.get(&issue).map_or(0, Vec::len),
        Err(error) => {
            tracing::warn!(%error, issue, "what the agent decided by itself could not be read");
            return (body, Some(said).filter(|said| *said != Said::Unsaid));
        }
    };
    // Another session, such as the Project Manager, cannot say it for its author.
    let own = author.is_some_and(|session| {
        gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV).is_ok_and(|id| id == session.id)
    });
    let missing = match (said, recorded) {
        (Said::Unsaid, 0) => "does not say whether you decided anything without asking".to_string(),
        (Said::Unsaid | Said::None, 1..) => {
            format!("does not list what you decided without asking ({recorded} on the Board)")
        }
        _ => String::new(),
    };
    if own && !missing.is_empty() {
        crate::cli::operation_warnings::push(
            "own_decisions_not_said",
            format!(
                "The pull request {missing}. Say it with `pr.edit` under `## {}`, one line each with its reason, without what must not be public, or `None`.",
                crate::own_decisions::PR_HEADING
            ),
        );
    }
    (
        crate::own_decisions::with_section(&body, recorded),
        Some(said),
    )
}

/// Snapshot the body submitted by a mutation, or the existing body for Ready.
/// File-backed mutations dispatch this same value after checking it.
fn pr_mutation_body<E: CliEnv>(env: &mut E, cmd: &PrCommand) -> std::io::Result<Option<String>> {
    let body = match cmd {
        PrCommand::CreateBody { body, .. } => Ok(Some(body.clone())),
        PrCommand::Create { file, .. } => env.read_file(file).map(Some),
        PrCommand::EditBody { body, .. } => Ok(body.clone()),
        PrCommand::Edit { file, .. } => file.as_deref().map(|path| env.read_file(path)).transpose(),
        PrCommand::Ready { number } => env
            .fetch_pr_quarantine_context(*number)
            .map(|context| Some(context.body)),
        other => Err(std::io::Error::other(format!(
            "not a PR mutation: {other:?} carries no PR body"
        ))),
    }?;
    if let Some(body) = body.as_deref() {
        if let PrCommand::Edit { number, .. } | PrCommand::EditBody { number, .. } = cmd {
            let previous = env.fetch_pr_quarantine_context(*number)?;
            return crate::session_launch::stamp_edited_github_body(
                body,
                &previous.body,
                env.github_writer().as_ref(),
            )
            .map(Some);
        }
    }
    Ok(body)
}

fn user_verification_rejection(body: &str) -> Option<&'static str> {
    gwt_git::pr_status::user_verification_results(body)
        .any(|value| {
            value
                .trim_matches(['*', '`', ' '])
                .to_ascii_lowercase()
                .starts_with("rejected")
        })
        .then_some("PR handoff refused: a recorded user verification failure is unresolved. Repair the reported behavior and update the verification result before retrying.")
}

const CI_HEADED_EVIDENCE: &str = "Headed Evidence: CI";
const CI_HEADED_REVIEW_PENDING: &str = "pending (ci headed)";
const WEBVIEW_CHECK: &str = "Test (Frontend + WebView E2E)";
const GITHUB_ACTIONS_APP_ID: i64 = 15368;

pub(super) fn uses_ci_headed_evidence(body: &str) -> bool {
    body.lines().any(|line| line == CI_HEADED_EVIDENCE)
}

fn protected_webview_check(policy: &serde_json::Value) -> bool {
    policy["checks"].as_array().is_some_and(|checks| {
        checks.iter().any(|check| {
            check["context"] == WEBVIEW_CHECK
                && check["app_id"].as_i64() == Some(GITHUB_ACTIONS_APP_ID)
        })
    })
}

/// A new PR is needed to trigger its own CI evidence. Delegate only when the
/// already-published, required workflow is also present in the candidate.
fn delegate_ci_headed<E: CliEnv>(
    env: &mut E,
    worktree: &std::path::Path,
    base: &str,
) -> Result<(), String> {
    let git = |args: &[&str]| {
        gwt_core::process::hidden_command("git")
            .current_dir(worktree)
            .args(args)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| output.stdout)
    };
    let published = git(&[
        "show",
        "refs/remotes/origin/develop:.github/workflows/test.yml",
    ]);
    let candidate = git(&["show", "HEAD:.github/workflows/test.yml"]);
    if base != "develop"
        || !matches!(env.github_repository(), Ok((owner, repo)) if owner == "akiojin" && repo == "gwt")
        || published != candidate
        || !published.is_some_and(|contents| {
            String::from_utf8_lossy(&contents).contains("id: headed-webview-evidence")
        })
    {
        return Err("CI evidence delivery requires the published gwt WebView workflow on develop. Use local measured verification (verify.run with headed_e2e_commands) when the workflow is unavailable or changed.".into());
    }
    let policy = env.required_status_checks(base).map_err(|error| {
        format!("Cannot read develop protection for CI evidence delivery: {error}")
    })?;
    if !protected_webview_check(&policy) {
        return Err(format!(
            "CI evidence delivery requires the GitHub Actions check `{WEBVIEW_CHECK}` on develop."
        ));
    }
    Ok(())
}

/// #4326: measured UI verification permits Ready independently of human review.
pub(super) fn ready_verification(
    worktree: &std::path::Path,
    session_id: Option<&str>,
    body: &str,
    is_pr_ready: bool,
) -> Result<Option<crate::cli::verification_record::VerificationRunRecord>, String> {
    ready_verification_with_ci(worktree, session_id, body, is_pr_ready, false)
}

fn ready_verification_with_ci(
    worktree: &std::path::Path,
    session_id: Option<&str>,
    body: &str,
    is_pr_ready: bool,
    ci_headed_delegated: bool,
) -> Result<Option<crate::cli::verification_record::VerificationRunRecord>, String> {
    use crate::cli::verification_record as verification;
    if let Some(refusal) = user_verification_rejection(body) {
        return Err(refusal.to_string());
    }
    let route = crate::cli::execution_state::session_launch_route(session_id);
    let user_result = gwt_git::pr_status::user_verification_result(body).unwrap_or_default();
    let legacy_autonomous =
        user_result.starts_with(gwt_git::pr_status::DEFERRED_USER_VERIFICATION_RESULT);
    let autonomous =
        route == Some(gwt_agent::LaunchRoute::Autonomous) || (route.is_none() && legacy_autonomous);
    let visual_result = body.lines().find_map(|line| {
        line.trim_start()
            .trim_start_matches(['-', '*', '#', '>', ' '])
            .strip_prefix("Agent Visual Check:")
            .map(|value| {
                value
                    .trim()
                    .trim_matches(['*', '`', ' '])
                    .to_ascii_lowercase()
            })
    });
    let plan = verification::load_plan(worktree)
        .map_err(|error| format!("PR handoff refused: verification plan is unreadable: {error}"))?;
    // Explicit command plans have no surfaces. Reclassify the current change
    // instead of treating an empty declaration as proof that UI is absent.
    let declared_ui = ci_headed_delegated
        || plan
            .as_ref()
            .is_some_and(|plan| plan.surfaces.iter().any(|surface| surface == "frontend"))
        || visual_result
            .as_deref()
            .is_some_and(|result| result == "pass" || result.starts_with("fail"));
    let ui_surface = declared_ui
        || crate::cli::verify_derivation::has_frontend_changes(worktree).map_err(|error| {
            format!("PR handoff refused: cannot classify UI changes: {error}. Restore the Git integration base and rerun verify.plan / verify.run.")
        })?;
    if !autonomous && !ui_surface {
        return Ok(None);
    }
    let recovery = if ui_surface {
        "PR handoff refused: UI changes require `Agent Visual Check: pass` and fresh measured Chromium E2E in dark and light themes. Register the complete matrix with verify.plan, then run verify.run with headed_e2e_commands naming the exact Playwright command in commands. Missing, skipped, unmeasured or failing execution cannot authorize Ready; in the gwt repository a browser that opened a window fails it too."
    } else {
        "PR handoff refused: autonomous Ready requires fresh passing verification. Register the complete matrix with verify.plan, then execute it with verify.run."
    };
    let visual_required_locally = ui_surface && !ci_headed_delegated;
    if ci_headed_delegated && visual_result.as_deref() != Some(CI_HEADED_REVIEW_PENDING) {
        return Err("CI evidence delivery requires `Agent Visual Check: pending (CI headed)` before the PR's evidence is generated.".into());
    }
    if visual_required_locally && visual_result.as_deref() != Some("pass") {
        return Err(recovery.to_string());
    }
    let completed_evidence = crate::cli::execution_state::load(worktree)
        .map_err(|error| format!("{recovery} Execution read failed: {error}"))?
        .filter(|execution| {
            execution.status == crate::cli::execution_state::ExecutionControlStatus::Completed
        })
        .and_then(|execution| {
            execution
                .completion_evidence
                .map(|completion| (execution.owner_number, completion))
        });
    let session_id = session_id.unwrap_or_default();
    let record = if let Some((owner_number, completion)) = &completed_evidence {
        verification::validate_completion_evidence_snapshot(
            worktree,
            session_id,
            *owner_number,
            completion,
        )
        .map_err(|error| {
            if let status @ verification::EvidenceStatus::UnsupportedFormat { .. } =
                verification::evaluate_evidence(worktree, session_id, Some(*owner_number))
            {
                return format!("PR handoff refused: {}", status.describe());
            }
            format!("{recovery} completion verification evidence is not current: {error}")
        })?
    } else {
        verification::load(worktree)
            .map_err(|error| {
                if matches!(
                    verification::evidence_read_error(&error),
                    verification::EvidenceStatus::UnsupportedFormat { .. }
                ) {
                    return format!("PR handoff refused: {error}");
                }
                format!("{recovery} Record read failed: {error}")
            })?
            .ok_or_else(|| recovery.to_string())?
    };
    if visual_required_locally && !record.headed_e2e_passed() {
        return Err(recovery.to_string());
    }
    if completed_evidence.is_none() {
        let evidence = if is_pr_ready {
            verification::evaluate_pr_ready_evidence(worktree, session_id, record.owner_number)
                .map(|_| ())
        } else {
            let status = verification::evaluate_evidence_snapshot(
                worktree,
                session_id,
                record.owner_number,
                plan.as_ref(),
                &record,
            );
            if status == verification::EvidenceStatus::Fresh
                || status == verification::EvidenceStatus::FreshWithQuarantine
                    && verification::pr_create_quarantine_refusal(
                        worktree, session_id, &record, body,
                    )
                    .is_none()
            {
                Ok(())
            } else {
                Err(status)
            }
        };
        evidence.map_err(|status| {
            if matches!(
                status,
                verification::EvidenceStatus::UnsupportedFormat { .. }
            ) {
                return format!("PR handoff refused: {}", status.describe());
            }
            format!("{recovery} Current evidence: {}.", status.describe())
        })?;
    }
    Ok(Some(record))
}

pub(super) fn run<E: CliEnv>(
    env: &mut E,
    cmd: PrCommand,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    run_with_data(env, cmd, out, &mut None)
}

/// Why an open pull request may not become Ready, for what it hides.
fn hidden_in_pr<E: CliEnv>(
    env: &mut E,
    number: u64,
    issue: Option<u64>,
    session: Option<&str>,
) -> std::io::Result<Option<String>> {
    let (branch, hidden) = env.hidden_in_pr(number)?;
    hidden_characters::refusal(
        env.repo_path(),
        &hidden_characters::Asked {
            branch: &branch,
            issue,
            session,
        },
        &hidden,
    )
}

pub(super) fn run_with_data<E: CliEnv>(
    env: &mut E,
    cmd: PrCommand,
    out: &mut String,
    data: &mut Option<serde_json::Value>,
) -> Result<i32, SpecOpsError> {
    if matches!(
        cmd,
        PrCommand::Create { draft: true, .. } | PrCommand::CreateBody { draft: true, .. }
    ) {
        out.push_str(DRAFT_PR_REFUSAL);
        out.push('\n');
        return Ok(2);
    }
    if let PrCommand::CreateFromCi(request) = cmd {
        return ci_delivery::run(env, request, out);
    }
    if let PrCommand::Ready { number } = &cmd {
        if let Some(code) = ci_delivery::ready_by_pm(env, *number, out) {
            return Ok(code);
        }
    }
    // SPEC-3248 P8b (T-112/FR-037/AS-33): Ready handoffs — a non-draft PR
    // creation or `pr.ready` — require the current session's execution to be
    // settled or backed by fresh verification evidence. Exact Board decision
    // references may classify failed commands for `pr.ready` only. A
    // terminally blocked execution refuses ordinary PR mutations and edits.
    // Draft creation is prohibited before the lifecycle gate. The registered
    // PM can promote existing Drafts using their producing verification above.
    // Close is containment: it must remain available
    // when producing authority or verification is unavailable (Issue #3693).
    let is_pr_mutation = matches!(
        cmd,
        PrCommand::Create { .. }
            | PrCommand::CreateBody { .. }
            | PrCommand::Edit { .. }
            | PrCommand::EditBody { .. }
            | PrCommand::Ready { .. }
    );
    let mut mutation_binding = None;
    let mut mutation_worktree = None;
    let mut mutation_body = None;
    let mut verification_guard = None;
    let mut ready_adjudications = Vec::new();
    if is_pr_mutation {
        let worktree = gwt_core::paths::resolve_current_worktree_root(env.repo_path());
        mutation_worktree = Some(worktree.clone());
        let session_id = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV)
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        mutation_binding = match crate::cli::execution_state::snapshot_pr_mutation_execution_binding(
            &worktree,
            session_id.as_deref(),
        ) {
            Ok(binding) => binding,
            Err(_) => {
                out.push_str(&format!(
                    "PR mutation refused: current execution authority requires the exact durable owning Session and generation binding; relaunch or continue the owning Session before retrying.{}\n",
                    crate::cli::verification_record::current_holder_recovery_guidance(
                        &worktree,
                        session_id.as_deref(),
                    ),
                ));
                return Ok(2);
            }
        };
        mutation_body = match pr_mutation_body(env, &cmd) {
            Ok(body) => body,
            Err(error) => {
                out.push_str(&format!(
                    "PR handoff refused: PR body is unreadable: {error}. Restore body access and retry the PR operation.\n"
                ));
                return Ok(2);
            }
        };
        if let Some(body) = mutation_body.as_deref() {
            for result in gwt_git::pr_status::user_verification_results(body) {
                if let Some(refusal) =
                    crate::cli::verification_record::autonomous_confirmation_refusal(
                        session_id.as_deref(),
                        result,
                    )
                {
                    out.push_str(&refusal);
                    return Ok(2);
                }
            }
        }
        let is_ready_handoff = matches!(
            cmd,
            PrCommand::Create { draft: false, .. }
                | PrCommand::CreateBody { draft: false, .. }
                | PrCommand::Ready { .. }
        );
        // Show the terminal lifecycle exit before stale/missing local evidence
        // can hide it behind another verify.run -> reopen instruction (#4214).
        if crate::cli::execution_state::load(&worktree)
            .map_err(super::io_as_api_error)?
            .is_some_and(|record| {
                record.status == crate::cli::execution_state::ExecutionControlStatus::Blocked
            })
        {
            if let Some(refusal) =
                crate::cli::execution_state::pr_handoff_refusal(&worktree, is_ready_handoff)
            {
                out.push_str(&refusal);
                out.push('\n');
                return Ok(2);
            }
        }
        if is_ready_handoff {
            let target_pr = match &cmd {
                PrCommand::Ready { number } => Some(*number),
                _ => None,
            };
            let body = mutation_body.as_deref().expect("Ready handoff body");
            let ci_headed_delegated = uses_ci_headed_evidence(body);
            if ci_headed_delegated {
                let policy = match &cmd {
                    PrCommand::Create { base, .. } | PrCommand::CreateBody { base, .. } => {
                        delegate_ci_headed(env, &worktree, base)
                    }
                    _ => Err("CI evidence delegation applies to new Ready PRs. Existing Drafts require local measured verification (verify.run with headed_e2e_commands).".into()),
                };
                if let Err(refusal) = policy {
                    out.push_str(&format!("PR handoff refused: {refusal}\n"));
                    return Ok(2);
                }
            }
            match ready_verification_with_ci(
                &worktree,
                session_id.as_deref(),
                body,
                target_pr.is_some(),
                ci_headed_delegated,
            ) {
                Ok(Some(record)) => {
                    verification_guard = Some(VerificationMutationGuard {
                        session_id: record.session_id.clone(),
                        owner_number: record.owner_number,
                        record_id: record.record_id.clone(),
                        run_hash: record.content_hash.clone(),
                        plan_hash: record.verification_plan_hash.clone(),
                        allow_ready_adjudication: target_pr.is_some(),
                        completion: None,
                    });
                }
                Ok(None) => {}
                Err(refusal) => {
                    out.push_str(&refusal);
                    out.push('\n');
                    return Ok(2);
                }
            }
            let completed_evidence = crate::cli::execution_state::load(&worktree)
                .map_err(super::io_as_api_error)?
                .filter(|record| {
                    record.status == crate::cli::execution_state::ExecutionControlStatus::Completed
                })
                .and_then(|record| {
                    record
                        .completion_evidence
                        .map(|evidence| (record.owner_number, evidence))
                });
            if let Some((owner_number, completion)) = completed_evidence {
                if completion.used_typed_quarantine && target_pr.is_none() {
                    out.push_str("PR handoff refused: creating a Ready PR requires normal passing verification. Repair the failing commands and rerun verify.plan / verify.run; Draft PR creation is prohibited. Existing Draft PRs may use pr.ready with their validated quarantine references.\n");
                    return Ok(2);
                }
                let session_id = session_id.as_deref().unwrap_or_default();
                if let Err(refusal) = crate::cli::verification_record::validate_completion_evidence(
                    env,
                    &worktree,
                    session_id,
                    owner_number,
                    &completion,
                    target_pr,
                ) {
                    out.push_str(&format!(
                        "PR handoff refused: completion verification evidence is not current: {refusal}\n"
                    ));
                    return Ok(2);
                }
                let guard = verification_guard.get_or_insert_with(|| VerificationMutationGuard {
                    session_id: session_id.to_string(),
                    owner_number: Some(owner_number),
                    record_id: completion.verification_record_id.clone(),
                    run_hash: completion.verification_run_hash.clone(),
                    plan_hash: completion.verification_plan_hash.clone(),
                    allow_ready_adjudication: false,
                    completion: None,
                });
                guard.completion = Some(completion);
            } else {
                match crate::cli::verification_record::load(&worktree) {
                    Ok(Some(verification)) if !verification.quarantined_failures.is_empty() => {
                        if target_pr.is_none() {
                            // #7326: a first-PR quarantine is validated against
                            // the submitted create body.
                            if let Some(refusal) =
                                crate::cli::verification_record::pr_create_quarantine_refusal(
                                    &worktree,
                                    session_id.as_deref().unwrap_or_default(),
                                    &verification,
                                    body,
                                )
                            {
                                out.push_str(&refusal);
                                out.push('\n');
                                return Ok(2);
                            }
                        } else {
                            let evidence = crate::cli::verification_record::evaluate_evidence(
                                &worktree,
                                session_id.as_deref().unwrap_or_default(),
                                None,
                            );
                            if evidence
                                != crate::cli::verification_record::EvidenceStatus::FreshWithQuarantine
                            {
                                out.push_str(&format!(
                                    "PR handoff refused: {}\n",
                                    evidence.describe()
                                ));
                                return Ok(2);
                            }
                            if let Err(refusal) = crate::cli::verification_record::validate_current_quarantine_references(
                                env,
                                &verification,
                                target_pr,
                            ) {
                                out.push_str(&format!(
                                    "PR handoff refused: typed quarantine evidence is not current: {refusal}\n"
                                ));
                                return Ok(2);
                            }
                        }
                        verification_guard.get_or_insert_with(|| VerificationMutationGuard {
                            session_id: session_id.unwrap_or_default().to_string(),
                            owner_number: verification.owner_number,
                            record_id: verification.record_id.clone(),
                            run_hash: verification.content_hash.clone(),
                            plan_hash: verification.verification_plan_hash.clone(),
                            allow_ready_adjudication: false,
                            completion: None,
                        });
                    }
                    Ok(Some(verification)) if verification_guard.is_none() => {
                        // Manual and unmanaged Ready handoffs must bind the
                        // compared SHA to the same fresh record at dispatch.
                        verification_guard = Some(VerificationMutationGuard {
                            session_id: session_id.unwrap_or_default().to_string(),
                            owner_number: verification.owner_number,
                            record_id: verification.record_id.clone(),
                            run_hash: verification.content_hash.clone(),
                            plan_hash: verification.verification_plan_hash.clone(),
                            allow_ready_adjudication: target_pr.is_some(),
                            completion: None,
                        });
                    }
                    Ok(_) => {}
                    Err(error) => {
                        out.push_str(&format!(
                            "PR handoff refused: verification evidence is unreadable: {error}\n"
                        ));
                        return Ok(2);
                    }
                }
            }
        }
        if matches!(cmd, PrCommand::Ready { .. }) {
            match crate::cli::execution_state::pr_ready_adjudications(env.repo_path()) {
                Ok(references) => ready_adjudications = references,
                Err(refusal) => {
                    out.push_str(&refusal);
                    out.push('\n');
                    return Ok(2);
                }
            }
        } else if let Some(refusal) =
            crate::cli::execution_state::pr_handoff_refusal(env.repo_path(), is_ready_handoff)
        {
            out.push_str(&refusal);
            out.push('\n');
            return Ok(2);
        }
        // SPEC-3590 FR-020: Work receipts are delivery bookkeeping, not PR
        // mutation authority. Keep this path receipt-independent; execution
        // authority, verification, and non-PR obligations remain gated here.
        // T-247: a Ready handoff with unsettled non-PR obligations is
        // premature; edits remain available while implementation continues.
        if is_ready_handoff {
            if let Some(session_id) = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV)
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
            {
                if let Some(refusal) = crate::cli::action_obligation::open_obligation_refusal(
                    &worktree,
                    &session_id,
                    &[crate::cli::action_obligation::ObligationKind::Pr],
                ) {
                    out.push_str(&format!("PR handoff refused: {refusal}\n"));
                    return Ok(2);
                }
            }
        }
    }
    let cmd_settles_pr_obligation = is_pr_mutation;
    let code = match cmd {
        PrCommand::CreateFromCi(_) => unreachable!("CI creation dispatched separately"),
        PrCommand::HeadCheck { base, head } => head_check::read(env, &base, head.as_deref(), out)?,
        PrCommand::ReviewTargetRecord { number } => review_target::record(env, number, out)?,
        PrCommand::Current => {
            match env.fetch_current_pr().map_err(super::io_as_api_error)? {
                Some(pr) => {
                    render_pr(out, &pr);
                    *data = Some(serde_json::to_value(&pr).map_err(super::serde_as_api_error)?);
                }
                None => {
                    out.push_str("no current pull request\n");
                    *data = Some(serde_json::Value::Null);
                }
            }
            0
        }
        PrCommand::List {
            stale_after_hours,
            escalate_after_cycles,
            refresh,
            include,
            force_reason,
        } => {
            let defaults = gwt_git::PrInventoryOptions::default();
            let options = gwt_git::PrInventoryOptions {
                stale_after_hours: stale_after_hours.unwrap_or(defaults.stale_after_hours),
                escalate_after_cycles: escalate_after_cycles
                    .unwrap_or(defaults.escalate_after_cycles),
                refresh,
                include: include.unwrap_or(defaults.include),
                force_reason,
                ..defaults
            };
            let mut read = env
                .list_open_prs(&options)
                .map_err(super::io_as_api_error)?;
            let prefs = crate::scheduler_prefs_path_for_repo_path(env.repo_path());
            if let Ok(prefs) = crate::load_scheduler_prefs(&prefs) {
                name_reviewed_merges(&mut read.items, &prefs);
            }
            let worktree = gwt_core::paths::resolve_current_worktree_root(env.repo_path());
            ci_delivery::withhold_unproven_ready(&worktree, &mut read.items);
            render_pr_inventory(out, &read);
            0
        }
        PrCommand::Create {
            base,
            head,
            title,
            labels,
            draft,
            ..
        }
        | PrCommand::CreateBody {
            base,
            head,
            title,
            labels,
            draft,
            ..
        } => {
            let body = mutation_body.as_deref().expect("PR creation body");
            let title = crate::process::public_text(&title).map_err(super::io_as_api_error)?;
            let pr = dispatch_pr_mutation(
                mutation_binding.as_ref(),
                verification_guard.as_ref().map(|guard| {
                    (
                        mutation_worktree.as_deref().expect("mutation worktree"),
                        guard,
                    )
                }),
                || {
                    let author_session = mutation_binding.as_ref().and_then(|binding| {
                        gwt_agent::Session::load(&gwt_core::paths::gwt_sessions_dir().join(format!("{}.toml", binding.session_id))).ok()
                    });
                    // spec-management FR-048: the decision of the branch.
                    let body = match mutation_worktree.as_deref() {
                        Some(worktree) => crate::spec_code::with_decision(worktree, body),
                        None => body.to_string(),
                    };
                    let (body, own_decisions) = with_own_decisions(
                        env.repo_path(),
                        author_session.as_ref(),
                        mutation_binding.as_ref().map(|binding| binding.owner_number),
                        body,
                    );
                    let mut checked_body = crate::session_launch::with_named_pr_author(&body, author_session.as_ref())?;
                    checked_body = crate::session_launch::stamp_github_body(
                        &checked_body,
                        env.github_writer().as_ref(),
                    )?;
                    let mut checked_head = head.clone();
                    if !draft {
                        let worktree = mutation_worktree.as_deref().expect("mutation worktree");
                        let record = crate::cli::verification_record::load(worktree)?;
                        if let Some(mut check) = env.compare_pr_head(
                            &base,
                            head.as_deref(),
                            record
                                .as_ref()
                                .and_then(|record| record.verified_head.as_deref()),
                        )? {
                            check.record_id = record.map(|record| record.record_id.clone());
                            let report = check.report()?;
                            crate::cli::trusted_store::write(
                                worktree,
                                &format!("pr-head-check-{}.json", uuid::Uuid::new_v4()),
                                report.as_bytes(),
                            )?;
                            out.push_str(&format!("PR head comparison: {report}\n"));
                            if !check.allowed() {
                                out.push_str(&check.refusal());
                                out.push('\n');
                                return Ok(None);
                            }
                            let hidden = hidden_characters::read(
                                worktree,
                                &check.base_head,
                                &check.remote_head,
                            )?;
                            let session = author_session.as_ref();
                            if let Some(reason) = hidden_characters::refusal(
                                worktree,
                                &hidden_characters::Asked {
                                    branch: &check.head_branch,
                                    issue: session.and_then(|session| session.linked_issue_number),
                                    session: session.map(|session| session.id.as_str()),
                                },
                                &hidden,
                            )? {
                                out.push_str(&format!("PR handoff refused: {reason}\n"));
                                return Ok(None);
                            }
                            if checked_head.is_none() {
                                checked_head = Some(check.head_branch.clone());
                            }
                            checked_body.push_str(&check.body_note()?);
                        }
                    }
                    let pr = env.create_pr(
                        &base,
                        checked_head.as_deref(),
                        &title,
                        &checked_body,
                        &labels,
                        draft,
                    )?;
                    record_mutated_workspace_pr_metadata(
                        env,
                        &pr,
                        mutation_binding.as_ref(),
                        head.as_deref(),
                        false,
                    )?;
                    if let Some(binding) = mutation_binding.as_ref() {
                        crate::work_results::record_pr_opened(env.repo_path(), binding.owner_number);
                        if let Some(said) = own_decisions {
                            crate::work_results::record_own_decisions(
                                env.repo_path(),
                                binding.owner_number,
                                said,
                            );
                        }
                    }
                    if let Some(session) = author_session.as_ref() {
                        if let Err(error) = crate::session_launch::record_named_issue_activity(
                            env.client(), session,
                            crate::session_launch::NamedIssueActivity::PrCreated { number: pr.number },
                        ) {
                            crate::cli::operation_warnings::push(
                                "named_issue_history_recording_skipped",
                                format!("PR #{} was created, but its named Issue history could not be recorded: {error}", pr.number),
                            );
                        }
                    }
                    Ok(Some(pr))
                },
            )
            .map_err(super::io_as_api_error)?;
            let Some(pr) = pr else {
                return Ok(2);
            };
            out.push_str("created pull request\n");
            render_pr(out, &pr);
            0
        }
        PrCommand::Edit {
            number,
            base,
            title,
            add_labels,
            ..
        }
        | PrCommand::EditBody {
            number,
            base,
            title,
            add_labels,
            ..
        } => {
            let title = title.as_deref().map(crate::process::public_text).transpose().map_err(super::io_as_api_error)?;
            let pr = dispatch_pr_mutation(
                mutation_binding.as_ref(),
                verification_guard.as_ref().map(|guard| {
                    (
                        mutation_worktree.as_deref().expect("mutation worktree"),
                        guard,
                    )
                }),
                || {
                    let pr = env.edit_pr(
                        number,
                        base.as_deref(),
                        title.as_deref(),
                        mutation_body.as_deref(),
                        &add_labels,
                    )?;
                    if let Some(binding) = mutation_binding.as_ref() {
                        record_explicit_pr_metadata(env, &pr, Some(binding))?;
                        // The section that was missing before.
                        let said = mutation_body.as_deref().map(crate::own_decisions::said_in);
                        if let Some(said) = said.filter(|said| *said != Said::Unsaid) {
                            crate::work_results::record_own_decisions(
                                env.repo_path(),
                                binding.owner_number,
                                said,
                            );
                        }
                    } else {
                        sync_edited_workspace_pr_metadata(env, &pr)?;
                    }
                    Ok(pr)
                },
            )
            .map_err(super::io_as_api_error)?;
            out.push_str("updated pull request\n");
            render_pr(out, &pr);
            review_target::hint(env.repo_path(), &pr, mutation_binding.as_ref(), out);
            0
        }
        PrCommand::Close { number, comment } => {
            let comment = comment.as_deref().map(crate::process::public_text).transpose().map_err(super::io_as_api_error)?;
            let pr = env
                .close_pr(number, comment.as_deref())
                .map_err(super::io_as_api_error)?;
            out.push_str("closed pull request\n");
            render_pr(out, &pr);
            0
        }
        PrCommand::View { number } => {
            let pr = env.fetch_pr(number).map_err(super::io_as_api_error)?;
            render_pr(out, &pr);
            *data = Some(serde_json::to_value(&pr).map_err(super::serde_as_api_error)?);
            let read = env.fetch_pr_head(number);
            let retained = read
                .as_ref()
                .ok()
                .and_then(|read| head_check::from_body(&read.body));
            // A passing canonical run on this PR's branch is newer than the
            // marker retained in the PR body at creation, so it wins
            // (Issue #7356); the body marker covers other checkouts.
            let local = (current_branch_name(env.repo_path()).as_deref()
                == Some(pr.head_ref_name.as_str()))
            .then(|| {
                crate::cli::verification_record::load(env.repo_path())
                    .ok()
                    .flatten()
            })
            .flatten()
            .filter(|record| {
                record.all_passed && crate::cli::verification_record::integrity_ok(record)
            })
            .filter(|_| {
                // An open PR from this repository's branch is this checkout's
                // own. Agents ask this every few seconds until the merge, so
                // only the rest costs another question.
                let own = env.github_repository().ok().is_some_and(|(owner, repo)| {
                    read.as_ref()
                        .ok()
                        .and_then(|read| read.open_head_repository.as_deref())
                        .is_some_and(|head| head.eq_ignore_ascii_case(&format!("{owner}/{repo}")))
                });
                own || env
                    .fetch_current_pr()
                    .ok()
                    .flatten()
                    .is_some_and(|current| current.number == number)
            })
            .and_then(|record| record.verified_head.clone());
            let verified =
                local.or_else(|| retained.as_ref().map(|check| check.verified_head.clone()));
            if let Some(verified) = verified {
                let base = read
                    .as_ref()
                    .ok()
                    .and_then(|read| read.base_ref_name.clone());
                match read.map(|read| read.head_sha) {
                    Ok(Some(remote)) => {
                        let head = retained.as_ref()
                            .map(|check| check.head_branch.as_str())
                            .unwrap_or(&pr.head_ref_name);
                        let check = base.and_then(|base| {
                            env.inspect_pr_head(&base, Some(head), &verified).ok().flatten()
                        })
                            .filter(|check| check.remote_head == remote);
                        let state = check.as_ref()
                            .map(|check| check.classification.as_str())
                            .unwrap_or_else(|| {
                                if remote == verified {
                                    "matched"
                                } else if crate::cli::verification_record::preserves_verified_head(
                                    env.repo_path(), &verified, &remote,
                                ) {
                                    "bookkeeping_or_base_sync"
                                } else {
                                    "drift"
                                }
                            });
                        let local_fresh = crate::cli::verification_record::load(env.repo_path())
                            .ok().flatten().is_some_and(|record| {
                                record.verified_head.as_deref() == Some(verified.as_str())
                                    && matches!(
                                        crate::cli::verification_record::evaluate_evidence(
                                            env.repo_path(), &record.session_id, record.owner_number,
                                        ),
                                        crate::cli::verification_record::EvidenceStatus::Fresh
                                            | crate::cli::verification_record::EvidenceStatus::FreshWithQuarantine
                                    )
                            });
                        out.push_str(&format!("PR head comparison: verified_head={verified} remote_head={remote} classification={state} local_verification_fresh={local_fresh}\n"));
                        if state == "unprovable" {
                            out.push_str("PR head comparison is unprovable; drift has not been established. Use pr.head_check to retry the comparison.\n");
                        } else if !matches!(state, "matched" | "bookkeeping_or_base_sync") {
                            out.push_str("PR head drift detected (classification=drift). Record this comparison with pr.comment or issue.comment; fast-forward locally and rerun verify.plan / verify.run before claiming the current PR snapshot is verified.\n");
                        }
                    }
                    result => out.push_str(&format!("PR head comparison: verified_head={verified} remote_head=unknown ({result:?})\n")),
                }
            } else {
                out.push_str("PR head comparison: unknown (no retained verified HEAD or local verification record).\n");
            }
            0
        }
        PrCommand::Ready { number } => {
            let open_threads = env
                .fetch_pr_review_threads(number)
                .map_err(super::io_as_api_error)?
                .iter()
                .filter(|thread| !thread.is_resolved)
                .count();
            if let Some(reason) = ci_delivery::open_review_refusal(number, Some(open_threads)) {
                out.push_str(&format!("PR handoff refused: {reason}\n"));
                return Ok(2);
            }
            let issue = mutation_binding
                .as_ref()
                .map(|binding| binding.owner_number);
            let session = mutation_binding
                .as_ref()
                .map(|binding| binding.session_id.as_str());
            if let Some(reason) =
                hidden_in_pr(env, number, issue, session).map_err(super::io_as_api_error)?
            {
                out.push_str(&format!("PR handoff refused: {reason}\n"));
                return Ok(2);
            }
            let adjudication_note = (!ready_adjudications.is_empty())
                .then(|| verification_adjudication_note(&ready_adjudications));
            let pr = dispatch_pr_mutation(
                mutation_binding.as_ref(),
                verification_guard.as_ref().map(|guard| {
                    (
                        mutation_worktree.as_deref().expect("mutation worktree"),
                        guard,
                    )
                }),
                || {
                    if let Some(note) = adjudication_note.as_deref() {
                        env.comment_on_pr(number, note)?;
                    }
                    let pr = env.mark_pr_ready(number)?;
                    record_explicit_pr_metadata(env, &pr, mutation_binding.as_ref())?;
                    Ok(pr)
                },
            )
            .map_err(super::io_as_api_error)?;
            out.push_str(&format!("marked pull request #{number} ready for review\n"));
            render_pr(out, &pr);
            review_target::hint(env.repo_path(), &pr, mutation_binding.as_ref(), out);
            0
        }
        // SPEC #3835 AC-15: the way out of `BEHIND`. Deliberately not a
        // "PR mutation" in the Ready-gate sense — it changes no PR content and
        // claims no verification, so the PM can run it on any owner's PR
        // without holding that owner's execution binding.
        PrCommand::UpdateBranch { number } => {
            let result = env
                .update_pr_branch(number)
                .map_err(super::io_as_api_error)?;
            match result.outcome {
                crate::cli::PrUpdateBranchOutcome::Updated => {
                    out.push_str(&format!(
                        "updated pull request #{number} branch with its base\n"
                    ));
                    0
                }
                crate::cli::PrUpdateBranchOutcome::Conflicted => {
                    out.push_str(&format!(
                        "update-branch refused: PR #{number} is CONFLICTED — merging the base \
                         would conflict, so nothing was pushed. Resolving the conflict is the \
                         owner's work; relaunch the owner instead of retrying.\n"
                    ));
                    if !result.detail.is_empty() {
                        out.push_str(&format!("detail: {}\n", result.detail));
                    }
                    2
                }
            }
        }
        PrCommand::Comment { number, file } => {
            let body = env.read_file(&file).map_err(super::io_as_api_error)?;
            let body =
                crate::session_launch::stamp_github_body(&body, env.github_writer().as_ref())
                    .map_err(super::io_as_api_error)?;
            env.comment_on_pr(number, &body)
                .map_err(super::io_as_api_error)?;
            out.push_str(&format!("created comment on PR #{number}\n"));
            0
        }
        PrCommand::CommentBody { number, body } => {
            let body =
                crate::session_launch::stamp_github_body(&body, env.github_writer().as_ref())
                    .map_err(super::io_as_api_error)?;
            env.comment_on_pr(number, &body)
                .map_err(super::io_as_api_error)?;
            out.push_str(&format!("created comment on PR #{number}\n"));
            0
        }
        PrCommand::Reviews { number } => {
            let reviews = env
                .fetch_pr_reviews(number)
                .map_err(super::io_as_api_error)?;
            render_pr_reviews(out, &reviews);
            0
        }
        PrCommand::ReviewThreads { number } => {
            let threads = env
                .fetch_pr_review_threads(number)
                .map_err(super::io_as_api_error)?;
            render_pr_review_threads(out, &threads);
            0
        }
        PrCommand::ReviewThreadsReplyAndResolve { number, file } => {
            let body = env.read_file(&file).map_err(super::io_as_api_error)?;
            let body = crate::process::public_text(&body).map_err(super::io_as_api_error)?;
            let resolved = env
                .reply_and_resolve_pr_review_threads(number, &body, None)
                .map_err(super::io_as_api_error)?;
            out.push_str(&format!(
                "replied to and resolved {resolved} review threads on PR #{number}\n"
            ));
            0
        }
        PrCommand::ReviewThreadsReplyAndResolveBody {
            number,
            body,
            thread_id,
        } => {
            let body = crate::process::public_text(&body).map_err(super::io_as_api_error)?;
            let resolved = env
                .reply_and_resolve_pr_review_threads(number, &body, thread_id.as_deref())
                .map_err(super::io_as_api_error)?;
            out.push_str(&format!(
                "replied to and resolved {resolved} review threads on PR #{number}\n"
            ));
            0
        }
        PrCommand::Checks { number } => {
            let report = env
                .fetch_pr_checks(number)
                .map_err(super::io_as_api_error)?;
            render_pr_checks(out, &report);
            0
        }
    };
    // Issue #4850: a skipped best-effort step is said on the text surface too,
    // so the argv path and the daemon log read the same warning the JSON
    // envelope carries in `warnings[]`.
    for warning in crate::cli::operation_warnings::snapshot() {
        out.push_str(&format!("warning: {}\n", warning.message));
    }
    if cmd_settles_pr_obligation && code == 0 {
        // P11: successful PR mutations settle open PR obligations.
        if let Some(session_id) = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV)
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
        {
            let worktree = gwt_core::paths::resolve_current_worktree_root(env.repo_path());
            crate::cli::action_obligation::settle_kinds_best_effort(
                &worktree,
                &session_id,
                &[crate::cli::action_obligation::ObligationKind::Pr],
                "pr mutation",
            );
        }
    }
    Ok(code)
}

fn sync_edited_workspace_pr_metadata<E: CliEnv>(env: &mut E, pr: &PrStatus) -> std::io::Result<()> {
    record_mutated_workspace_pr_metadata(env, pr, None, None, true)
}

// Explicit-number mutations can target somebody else's PR. The current-PR
// lookup verifies both the branch and repository (including fork filtering);
// a matching head name alone is not sufficient proof.
fn record_explicit_pr_metadata<E: CliEnv>(
    env: &mut E,
    pr: &PrStatus,
    binding: Option<&gwt_agent::SessionExecutionBinding>,
) -> std::io::Result<()> {
    let current = env.fetch_current_pr().map_err(|error| {
        std::io::Error::other(format!(
            "PR #{} was updated, but its Work link could not be verified: {error}",
            pr.number
        ))
    })?;
    if current.is_some_and(|current| current.number == pr.number) {
        record_mutated_workspace_pr_metadata(env, pr, binding, None, false)?;
    }
    Ok(())
}

// Called inside dispatch_pr_mutation's existing owner/Session lease. A valid
// execution binding remains authoritative when the shared current projection
// no longer carries the Session, including delivery after Work finalization.
/// Issue #4850 AC-1: how long the post-mutation Work metadata recording may
/// wait for the workspace Work items / verification locks. The GitHub
/// mutation is already committed when this runs, so an unbounded wait hangs
/// `pr.edit` with the PR updated remotely and nothing to show for it locally
/// (five-minute stalls on a contended host). Past the bound the recording is
/// skipped with a warning that names the observed holder, never a hang.
const PR_METADATA_RECORD_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);

/// The warning code the envelope carries when the recording was skipped.
pub(crate) const WORK_PR_METADATA_RECORDING_SKIPPED: &str = "work_pr_metadata_recording_skipped";

#[cfg(test)]
thread_local! {
    static PR_METADATA_RECORD_DEADLINE_OVERRIDE: std::cell::Cell<Option<std::time::Duration>> =
        const { std::cell::Cell::new(None) };
}

fn pr_metadata_record_deadline() -> std::time::Duration {
    #[cfg(test)]
    if let Some(override_) = PR_METADATA_RECORD_DEADLINE_OVERRIDE.with(std::cell::Cell::get) {
        return override_;
    }
    PR_METADATA_RECORD_DEADLINE
}

pub(super) fn record_mutated_workspace_pr_metadata<E: CliEnv>(
    env: &mut E,
    pr: &PrStatus,
    binding: Option<&gwt_agent::SessionExecutionBinding>,
    requested_head: Option<&str>,
    require_existing_pr: bool,
) -> std::io::Result<()> {
    // Issue #4850 AC-1: bound every local lock this step takes. Nested
    // deadlines keep the earliest, so an ambient (shorter) deadline still
    // wins; without one this used to wait forever on `works.lock`.
    let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        gwt_core::operation_deadline::now() + pr_metadata_record_deadline(),
    );
    let retry_operation = if pr.state == gwt_git::pr_status::PrState::Merged {
        "pr.edit"
    } else {
        "pr.ready"
    };
    let result = (|| {
        let worktree = gwt_core::paths::resolve_current_worktree_root(env.repo_path());
        // Issue #8949 / #8986: a restored Session or another member took over
        // the assignment and its row.
        if let Some((session, successor)) = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV)
            .ok()
            .and_then(|session| {
                crate::agent_names::session_successor(&worktree, session.trim())
                    .transpose()
                    .map(|successor| (session, successor))
            })
        {
            return Err(std::io::Error::other(format!(
                "Session {} no longer holds its assignment; Session {} took it over",
                session.trim(),
                successor?,
            )));
        }
        // A reused branch can resolve to a historical merged PR. Identity
        // alone does not prove that the current generation's source shipped.
        if pr.state == gwt_git::pr_status::PrState::Merged
            && !merged_pr_contains_current_head(env, pr.number)
        {
            crate::cli::operation_warnings::push(
                "merged_pr_work_link_skipped",
                format!(
                    "PR #{} was updated on GitHub, but its Work association was skipped: the merged PR head could not be proven to contain the current HEAD with no uncommitted source. Check the PR head and local source before retrying the Work association.",
                    pr.number,
                ),
            );
            return Ok(());
        }
        // Certify the exact shared event returned by either authorized writer.
        // A machine-local merge refresh has no shard to certify.
        let event = if let Some(binding) = binding {
            let branch = current_branch_name(env.repo_path())
                .ok_or_else(|| std::io::Error::other("current branch is unavailable"))?;
            if requested_head.is_some_and(|head| {
                !requested_head_matches_workspace_branch(env.repo_path(), head, Some(&branch))
            }) {
                return Ok(());
            }
            let kind = match binding.owner_kind.as_str() {
                "issue" => crate::cli::execution_state::ExecutionOwnerKind::Issue,
                "spec" => crate::cli::execution_state::ExecutionOwnerKind::Spec,
                _ => return Err(std::io::Error::other("invalid execution owner kind")),
            };
            let owner = crate::cli::execution_state::ExecutionOwnerKey {
                kind,
                number: binding.owner_number,
            }
            .canonical_work_owner_label();
            let container = gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
                branch: Some(branch),
                worktree_path: Some(std::fs::canonicalize(&worktree)?),
                pr_number: Some(pr.number),
                pr_url: Some(pr.url.clone()),
                pr_state: Some(pr.state.to_string()),
            };
            gwt_core::workspace_projection::record_workspace_pr_metadata_for_execution(
                &worktree,
                &owner,
                &binding.session_id,
                &container,
            )
            .map_err(|error| std::io::Error::other(error.to_string()))?
        } else {
            sync_workspace_pr_metadata_for_target(env, pr, requested_head, require_existing_pr)?
        };
        if let Some(event) = event {
            crate::cli::verification_record::certify_pr_delivery_event(&worktree, &event)?;
            if binding.is_some() && pr.state == gwt_git::pr_status::PrState::Merged {
                gwt_core::workspace_projection::emit_workspace_done_event_if_absent(
                    &worktree,
                    &event.work_item_id,
                    gwt_core::timestamp::UtcTimestamp::now(),
                )
                .map_err(|error| std::io::Error::other(error.to_string()))?;
            }
        }
        Ok(())
    })();
    match result {
        Ok(()) => Ok(()),
        // Issue #4850 AC-1/AC-2: out of budget is not a broken binding. The
        // remote mutation stands; say what was skipped, and who held the
        // lock (the named lock's observed holder rides in `error`).
        Err(error) if gwt_core::operation_deadline::is_deadline_expired(&error) => {
            crate::cli::operation_warnings::push(
                WORK_PR_METADATA_RECORDING_SKIPPED,
                format!(
                    "PR #{} ({}) was updated on GitHub, but local Work PR metadata recording was skipped: it did not obtain the workspace lock within {}s ({error}). Retry {retry_operation} for this existing PR once the lock holder finishes; do not create another PR.",
                    pr.number,
                    pr.url,
                    pr_metadata_record_deadline().as_secs(),
                ),
            );
            Ok(())
        }
        Err(error) => Err(std::io::Error::other(format!(
            "PR #{} ({}) was updated on GitHub, but Work PR metadata was not recorded: {error}. Repair the Work binding and retry {retry_operation} for this existing PR; do not create another PR.",
            pr.number, pr.url
        ))),
    }
}

fn merged_pr_contains_current_head<E: CliEnv>(env: &mut E, number: u64) -> bool {
    let Ok(Some(head)) = env.fetch_pr_head_sha(number) else {
        return false;
    };
    if !matches!(head.len(), 40 | 64) || !head.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return false;
    }
    let worktree = gwt_core::paths::resolve_current_worktree_root(env.repo_path());
    let clean = gwt_core::process::hidden_command("git")
        .args([
            "status",
            "--porcelain",
            "-z",
            "--untracked-files=normal",
            "--",
            ".",
            crate::cli::delivery_paths::BOOKKEEPING_GIT_EXCLUDE,
        ])
        .current_dir(&worktree)
        .output()
        .is_ok_and(|output| output.status.success() && output.stdout.is_empty());
    clean
        && gwt_core::process::hidden_command("git")
            .args(["merge-base", "--is-ancestor", "HEAD", &head])
            .current_dir(&worktree)
            .output()
            .is_ok_and(|output| output.status.success())
}

fn sync_workspace_pr_metadata_for_target<E: CliEnv>(
    env: &E,
    pr: &PrStatus,
    requested_head: Option<&str>,
    require_existing_pr: bool,
) -> std::io::Result<Option<gwt_core::workspace_projection::WorkEvent>> {
    use gwt_core::workspace_projection::{
        transact_workspace_state_for_work_event_root, WorkEvent, WorkEventKind,
        WorkspaceExecutionContainerRef,
    };

    let Some(branch) = current_branch_name(env.repo_path()) else {
        return Ok(None);
    };
    let worktree_root = gwt_core::paths::resolve_current_worktree_root(env.repo_path());
    let Ok(worktree) = std::fs::canonicalize(&worktree_root) else {
        return Ok(None);
    };
    if requested_head.is_some_and(|head| {
        !requested_head_matches_workspace_branch(env.repo_path(), head, Some(&branch))
    }) {
        return Ok(None);
    }
    let matches_identity = |candidate_branch: Option<&str>,
                            candidate_path: Option<&std::path::Path>| {
        candidate_branch == Some(branch.as_str())
            && candidate_path
                .and_then(|path| std::fs::canonicalize(path).ok())
                .is_some_and(|path| path == worktree)
    };
    let session_id = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let recorded = transact_workspace_state_for_work_event_root(
        &worktree_root,
        &worktree_root,
        |projection, work_items, _| {
            let current_matches = projection.git_details.as_ref().is_some_and(|details| {
                matches_identity(details.branch.as_deref(), details.worktree_path.as_deref())
            });
            let mut candidates = work_items.work_items.iter().flat_map(|item| {
                item.execution_containers
                    .iter()
                    .filter(|container| {
                        matches_identity(
                            container.branch.as_deref(),
                            container.worktree_path.as_deref(),
                        )
                    })
                    .map(move |container| (item, container))
            });
            let target = candidates.next();
            // A shared current projection is not authority to choose among Works.
            if candidates.next().is_some() {
                return Ok((None, vec![]));
            }
            let (id, status, mut container) = if let Some((item, container)) = target {
                (
                    item.id.clone(),
                    Some(item.status_category),
                    container.clone(),
                )
            } else if current_matches {
                let item = work_items
                    .work_items
                    .iter()
                    .find(|item| item.id == projection.id);
                if item.is_some_and(|item| !item.execution_containers.is_empty()) {
                    return Ok((None, vec![]));
                }
                let details = projection
                    .git_details
                    .as_ref()
                    .expect("matching current details");
                (
                    projection.id.clone(),
                    item.map(|item| item.status_category),
                    WorkspaceExecutionContainerRef {
                        branch: details.branch.clone(),
                        worktree_path: details.worktree_path.clone(),
                        pr_number: details.pr_number,
                        pr_url: details.pr_url.clone(),
                        pr_state: details.pr_state.clone(),
                    },
                )
            } else {
                return Ok((None, vec![]));
            };
            // Cross-current writes retain the transaction's existing Session
            // authority contract; matching a container alone cannot grant it.
            if projection.id != id
                && !session_id.as_deref().is_some_and(|session| {
                    projection
                        .latest_agent_for_session(session)
                        .is_some_and(|agent| {
                            agent.is_assigned()
                                && agent.workspace_id.as_deref() == Some(id.as_str())
                        })
                })
            {
                return Ok((None, vec![]));
            }
            let update_current = current_matches && projection.id == id;
            if require_existing_pr
                && container.pr_number != Some(pr.number)
                && !(update_current
                    && projection
                        .git_details
                        .as_ref()
                        .is_some_and(|details| details.pr_number == Some(pr.number)))
            {
                return Ok((None, vec![]));
            }
            container.pr_number = Some(pr.number);
            container.pr_state = Some(pr.state.to_string());
            container.pr_url = (!pr.url.trim().is_empty()).then_some(pr.url.clone());
            let now = gwt_core::timestamp::UtcTimestamp::now();
            if update_current {
                let details = projection
                    .git_details
                    .as_mut()
                    .expect("matching current details");
                details.pr_number = container.pr_number;
                details.pr_state = container.pr_state.clone();
                details.pr_url = container.pr_url.clone();
                details.pr_created_at = pr.created_at;
                projection.updated_at = now;
            }
            let already_recorded = target.is_some_and(|(_, existing)| existing == &container);
            let events = if already_recorded {
                vec![]
            } else {
                let mut event = WorkEvent::new(WorkEventKind::Pr, id.clone(), now);
                event.status_category = status;
                event.agent_session_id = session_id.clone();
                event.execution_container = Some(container);
                vec![event]
            };
            let shared_event = events
                .first()
                .filter(|event| !work_items.is_completed_pr_merge_refresh(event))
                .cloned();
            Ok((Some((id, shared_event)), events))
        },
    );
    let recorded = match recorded {
        Ok(recorded) => recorded,
        Err(error) => {
            let error = match error {
                gwt_core::GwtError::Io(error) => error,
                other => std::io::Error::other(other.to_string()),
            };
            if gwt_core::operation_deadline::is_deadline_expired(&error) {
                return Err(error);
            }
            // No execution binding promised this record, so the PR operation
            // still succeeds, but never silently.
            crate::cli::operation_warnings::push(
                WORK_PR_METADATA_RECORDING_SKIPPED,
                format!(
                    "PR #{} ({}) was updated on GitHub, but it was not recorded on the local Work: {error}. Do not create another PR.",
                    pr.number, pr.url
                ),
            );
            return Ok(None);
        }
    };

    // SPEC-2359 US-37 / FR-117: merged polling remains idempotent for the
    // selected Work, including when another Work owns the shared current.
    if let Some((work_item_id, _)) = recorded.as_ref() {
        if pr.state.to_string().eq_ignore_ascii_case("merged") {
            let _ = gwt_core::workspace_projection::emit_workspace_done_event_if_absent(
                env.repo_path(),
                work_item_id,
                gwt_core::timestamp::UtcTimestamp::now(),
            );
        }
    }
    Ok(recorded.and_then(|(_, event)| event))
}

fn requested_head_matches_workspace_branch(
    repo_path: &std::path::Path,
    requested_head: &str,
    current_branch: Option<&str>,
) -> bool {
    let (requested_owner, requested_branch) = split_head_owner_and_branch(requested_head);
    if let Some(requested_owner) = requested_owner {
        let Some((repo_owner, _repo_name)) = gh::github_remote_owner_and_repo(repo_path) else {
            return false;
        };
        if !requested_owner.eq_ignore_ascii_case(&repo_owner) {
            return false;
        }
    }
    current_branch == Some(requested_branch)
}

fn split_head_owner_and_branch(head: &str) -> (Option<&str>, &str) {
    match head.split_once(':') {
        Some((owner, branch)) if !owner.is_empty() && !branch.is_empty() => (Some(owner), branch),
        _ => (None, head),
    }
}

fn current_branch_name(repo_path: &std::path::Path) -> Option<String> {
    let output = gwt_core::process::hidden_command("git")
        .args(["branch", "--show-current"])
        .current_dir(repo_path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let branch = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!branch.is_empty()).then_some(branch)
}

fn parse_pr_create_args(args: &[&String]) -> Result<PrCommand, CliParseError> {
    let mut base: Option<String> = None;
    let mut head: Option<String> = None;
    let mut title: Option<String> = None;
    let mut file: Option<String> = None;
    let mut labels: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--base" => {
                i += 1;
                if i >= args.len() {
                    return Err(CliParseError::MissingFlag("--base"));
                }
                base = Some(args[i].clone());
            }
            "--head" => {
                i += 1;
                if i >= args.len() {
                    return Err(CliParseError::MissingFlag("--head"));
                }
                head = Some(args[i].clone());
            }
            "--title" => {
                i += 1;
                if i >= args.len() {
                    return Err(CliParseError::MissingFlag("--title"));
                }
                title = Some(args[i].clone());
            }
            "-f" | "--file" => {
                i += 1;
                if i >= args.len() {
                    return Err(CliParseError::MissingFlag("-f"));
                }
                file = Some(args[i].clone());
            }
            "--label" => {
                i += 1;
                if i >= args.len() {
                    return Err(CliParseError::MissingFlag("--label"));
                }
                labels.push(args[i].clone());
            }
            "--draft" => {
                return Err(CliParseError::InvalidValue {
                    flag: "--draft",
                    reason: DRAFT_PR_REFUSAL,
                })
            }
            other => return Err(CliParseError::UnknownSubcommand(other.to_string())),
        }
        i += 1;
    }
    Ok(PrCommand::Create {
        base: base.ok_or(CliParseError::MissingFlag("--base"))?,
        head,
        title: title.ok_or(CliParseError::MissingFlag("--title"))?,
        file: file.ok_or(CliParseError::MissingFlag("-f"))?,
        labels,
        draft: false,
    })
}

fn parse_pr_list_args(args: &[&String]) -> Result<PrCommand, CliParseError> {
    let mut stale_after_hours: Option<i64> = None;
    let mut escalate_after_cycles: Option<u32> = None;
    let mut refresh = false;
    let mut include: Option<gwt_git::PrInventoryInclude> = None;
    let mut force_reason: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--refresh" => refresh = true,
            "--force-reason" => {
                i += 1;
                let reason = args
                    .get(i)
                    .ok_or(CliParseError::MissingFlag("--force-reason"))?;
                force_reason = Some(reason.to_string());
            }
            "--include" => {
                i += 1;
                let raw = args.get(i).ok_or(CliParseError::MissingFlag("--include"))?;
                let mut parsed = gwt_git::PrInventoryInclude {
                    checks: false,
                    body: false,
                };
                for name in raw
                    .split(',')
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                {
                    match name {
                        "checks" => parsed.checks = true,
                        "body" => parsed.body = true,
                        _ => {
                            return Err(CliParseError::InvalidValue {
                                flag: "--include",
                                reason: "expected checks and/or body",
                            })
                        }
                    }
                }
                include = Some(parsed);
            }
            "--stale-after-hours" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or(CliParseError::MissingFlag("--stale-after-hours"))?;
                stale_after_hours = Some(
                    raw.parse()
                        .map_err(|_| CliParseError::InvalidNumber((*raw).clone()))?,
                );
            }
            "--escalate-after-cycles" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or(CliParseError::MissingFlag("--escalate-after-cycles"))?;
                escalate_after_cycles = Some(
                    raw.parse()
                        .map_err(|_| CliParseError::InvalidNumber((*raw).clone()))?,
                );
            }
            other => return Err(CliParseError::UnknownSubcommand(other.to_string())),
        }
        i += 1;
    }
    Ok(PrCommand::List {
        stale_after_hours,
        escalate_after_cycles,
        refresh,
        include,
        force_reason,
    })
}

fn parse_pr_edit_args(args: &[&String]) -> Result<PrCommand, CliParseError> {
    let Some(number_arg) = args.first() else {
        return Err(CliParseError::Usage);
    };
    let number = number_arg
        .parse()
        .map_err(|_| CliParseError::InvalidNumber((*number_arg).clone()))?;
    let mut base: Option<String> = None;
    let mut title: Option<String> = None;
    let mut file: Option<String> = None;
    let mut add_labels: Vec<String> = Vec::new();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--base" => {
                i += 1;
                if i >= args.len() || args[i].trim().is_empty() {
                    return Err(CliParseError::MissingFlag("--base"));
                }
                base = Some(args[i].clone());
            }
            "--title" => {
                i += 1;
                if i >= args.len() {
                    return Err(CliParseError::MissingFlag("--title"));
                }
                title = Some(args[i].clone());
            }
            "-f" | "--file" => {
                i += 1;
                if i >= args.len() {
                    return Err(CliParseError::MissingFlag("-f"));
                }
                file = Some(args[i].clone());
            }
            "--add-label" => {
                i += 1;
                if i >= args.len() {
                    return Err(CliParseError::MissingFlag("--add-label"));
                }
                add_labels.push(args[i].clone());
            }
            other => return Err(CliParseError::UnknownSubcommand(other.to_string())),
        }
        i += 1;
    }
    if base.is_none() && title.is_none() && file.is_none() && add_labels.is_empty() {
        return Err(CliParseError::Usage);
    }
    Ok(PrCommand::Edit {
        number,
        base,
        title,
        file,
        add_labels,
    })
}

/// A pull request whose task passed its independent review at this very commit
/// and that GitHub would merge now, while nothing is set to merge it: name the
/// operation that does. In a repository without a merge workflow nobody else
/// would, and the task never ended.
fn name_reviewed_merges(items: &mut [gwt_git::PrInventoryItem], prefs: &crate::SchedulerPrefs) {
    for item in items.iter_mut().filter(|item| {
        item.lifecycle == "MERGE-CANDIDATE"
            && !item.is_draft
            && !item.auto_merge_enabled
            && item.is_cross_repository == Some(false)
            && item.blocker.is_none()
    }) {
        let reviewed = prefs.autonomous_records.iter().any(|record| {
            (record.phase == crate::AutonomousPhase::Delivering
                || handed_over_for_its_merge(prefs, record, item.number))
                && record.pr_number == Some(item.number)
                && record.reviewed_sha.is_some()
                && record.reviewed_sha == item.head_sha
        });
        if reviewed {
            item.default_action = "merge: the independent review of this head passed".to_string();
            item.default_action_operation = Some("pr.auto_merge.enable".to_string());
        }
    }
}

/// Issues asked a person because nothing merged this passed pull request in
/// time (`DeliveringExit::NobodyMerges`). The PM may still merge it. Every other
/// reason to ask a person, a stop by the person included, stays theirs alone.
fn handed_over_for_its_merge(
    prefs: &crate::SchedulerPrefs,
    record: &crate::AutonomousIssueRecord,
    pr_number: u64,
) -> bool {
    record.phase == crate::AutonomousPhase::NeedsHuman
        && record.review_passed == Some(true)
        && prefs.autonomous_mode
        && prefs.failed_issues.iter().any(|failed| {
            failed.issue_number == record.issue_number
                && failed.message.starts_with(&format!(
                    "PR #{pr_number} passed its review and checks, but auto-merge is not on for it"
                ))
        })
}

pub(super) fn render_pr_inventory(out: &mut String, read: &gwt_git::PrInventoryRead) {
    let rows: Vec<serde_json::Value> = read
        .items
        .iter()
        .map(|item| {
            let mut row = serde_json::json!({
                "kind": "pull_request",
                "number": item.number,
                "title": item.title,
                "url": item.url,
                "is_draft": item.is_draft,
                "updated_at": item.updated_at,
                "mergeable": item.mergeable,
                "merge_state_status": item.merge_state_status,
                "ci_status": item.ci_status,
                "review_status": item.review_status,
                "closing_issues": item.closing_issues,
                "head_ref_name": item.head_ref_name,
                "base_ref_name": item.base_ref_name,
                "lifecycle": item.lifecycle,
                "lifecycle_source": item.lifecycle_source,
                "stale": item.stale,
                "stale_after_hours": item.stale_after_hours,
                "dwell_hours": item.dwell_hours,
                // Issue #4836: `created_at` and `age_hours` were computed but
                // never emitted, so the field the PM was told to read did not
                // reach it. `dwell_hours` resets on every `updated_at` bump —
                // a branch update, a label change, a check write — so a PR the
                // PM re-bases each cycle reports a dwell of 0 however long it
                // has actually waited. `age_hours` is the one that does not move.
                "created_at": item.created_at,
                "age_hours": item.age_hours,
                // Issue #4836 AC-2: the native flag records only the intent to
                // merge. Read it together with `lifecycle`:
                // `AUTO-MERGE-STALLED` means armed, promotable, and still open.
                "auto_merge_enabled": item.auto_merge_enabled,
                "owner_issue_closed": item.owner_issue_closed,
                "owner_issue": item.owner_issue,
                "owner_issue_source": item.owner_issue_source,
                "default_action": item.default_action,
                "default_action_executable": item.default_action_executable,
                "default_action_operation": item.default_action_operation,
                "blocker": item.blocker,
                "fallback": item.fallback,
                "unchanged_cycles": item.unchanged_cycles,
                "escalate_after_cycles": item.escalate_after_cycles,
                "escalation_due": item.escalation_due,
            });
            if let Some(deferred) = item.deferred_user_verification {
                row["deferred_user_verification"] = serde_json::json!(deferred);
            }
            if let Some(head_sha) = &item.head_sha {
                row["head_sha"] = serde_json::json!(head_sha);
            }
            if let Some(is_cross_repository) = item.is_cross_repository {
                row["is_cross_repository"] = serde_json::json!(is_cross_repository);
            }
            // SPEC #3835 AC-3 / AC-4 / AC-6: the facts the PM used to collect
            // by hand. Each is omitted when it was not measured, so an absent
            // key reads as "unknown" rather than as a zero.
            if let Some(counts) = item.check_counts {
                row["check_counts"] = serde_json::json!(counts);
            }
            if let Some(conflict) = &item.conflict {
                row["conflict"] = serde_json::json!(conflict);
            }
            if let Some(unresolved) = item.unresolved_review_threads {
                row["unresolved_review_threads"] = serde_json::json!(unresolved);
            }
            if let Some(complete) = item.coderabbit_review_complete {
                row["coderabbit_review_complete"] = serde_json::json!(complete);
            }
            if let Some(blocker) = &item.ready_to_promote_blocker {
                row["ready_to_promote_blocker"] = serde_json::json!(blocker);
            }
            // Issue #4872 AC-4: what the merge queue is doing with a row that
            // is, or may be held as, `BEHIND`. Probed for those rows only, so
            // the key is absent — unknown, not "no queue" — everywhere else.
            if let Some(queue) = &item.merge_queue {
                row["merge_queue"] = serde_json::json!(queue);
            }
            if let Some(strict) = item.required_status_checks_strict {
                row["required_status_checks_strict"] = serde_json::json!(strict);
            }
            row
        })
        .collect();
    // Issue #4074 FR-005: branches whose commits have nowhere to land ride
    // along with the PR rows, so one PM read covers both the PRs in flight and
    // the work that never got one.
    let (bookkeeping_only, unlanded): (Vec<_>, Vec<_>) = read
        .unlanded_branches
        .iter()
        .partition(|branch| branch.has_non_gwt_changes == Some(false));
    let render_branch = |branch: &gwt_git::UnlandedBranch| {
        serde_json::json!({
            "branch": branch.branch,
            "owner_issue": branch.owner_issue,
            "ahead": branch.ahead,
            "last_commit_at": branch.last_commit_at,
            "has_open_pr": branch.has_open_pr,
            "has_non_gwt_changes": branch.has_non_gwt_changes,
        })
    };
    let unlanded: Vec<serde_json::Value> = unlanded.into_iter().map(render_branch).collect();
    let bookkeeping_only: Vec<serde_json::Value> =
        bookkeeping_only.into_iter().map(render_branch).collect();
    // A stale open-PR set cannot establish branch absence. Null means this
    // stocktake was not observed; an empty array means it was observed empty.
    let stocktake_observed = read.source != "stale-cache";
    // Issue #3891: provenance and cost of the read travel with the rows so a
    // cached or throttled inventory is never mistaken for a live one.
    let payload = serde_json::json!({
        "count": rows.len(),
        "source": read.source,
        "fetched_at": read.fetched_at,
        "cache_age_secs": read.cache_age_secs,
        "throttled": read.throttled,
        "github_calls": read.github_calls,
        "hydrated": read.hydrated,
        "skipped_unchanged": read.skipped_unchanged,
        "pull_requests": rows,
        "unlanded_branch_count": stocktake_observed.then_some(unlanded.len()),
        "unlanded_branches": stocktake_observed.then_some(unlanded),
        "bookkeeping_only_branch_count": stocktake_observed.then_some(bookkeeping_only.len()),
        "bookkeeping_only_branches": stocktake_observed.then_some(bookkeeping_only),
    });
    match serde_json::to_string_pretty(&payload) {
        Ok(rendered) => {
            out.push_str(&rendered);
            out.push('\n');
        }
        Err(error) => out.push_str(&format!("pr.list JSON: {error}\n")),
    }
}

pub(super) fn render_pr(out: &mut String, pr: &PrStatus) {
    out.push_str(&format!("PR #{} [{}] {}\n", pr.number, pr.state, pr.title));
    out.push_str(&format!("url: {}\n", pr.url));
    // SPEC #3835 AC-1: without the head branch the PM had to list every remote
    // `work/*` ref and match commit subjects to find the PR's owner.
    out.push_str(&format!("head_ref_name: {}\n", pr.head_ref_name));
    out.push_str(&format!("ci: {}\n", pr.ci_status));
    // SPEC #3835 AC-3: `ci: PENDING` alone cannot tell a skipped check from a
    // running one, so the individual states travel with the summary.
    if let Some(counts) = pr.check_counts {
        out.push_str(&format!(
            "checks: {} success / {} failure / {} skipped / {} in_progress (of {})\n",
            counts.success, counts.failure, counts.skipped, counts.in_progress, counts.total
        ));
    }
    out.push_str(&format!("mergeable: {}\n", pr.effective_merge_status()));
    out.push_str(&format!("merge_state: {}\n", pr.merge_state_status));
    out.push_str(&format!("review: {}\n", pr.review_status));
}

pub(super) fn render_pr_checks(out: &mut String, summary: &PrChecksSummary) {
    out.push_str(&format!("summary: {}\n", summary.summary));
    out.push_str(&format!("ci: {}\n", summary.ci_status));
    out.push_str(&format!("merge: {}\n", summary.merge_status));
    out.push_str(&format!("review: {}\n", summary.review_status));
    if summary.checks.is_empty() {
        out.push_str("no checks\n");
        return;
    }
    for check in &summary.checks {
        out.push_str(&format!(
            "- {} [{} / {}]\n",
            check.name, check.state, check.conclusion
        ));
        if !check.workflow.is_empty() {
            out.push_str(&format!("  workflow: {}\n", check.workflow));
        }
        if !check.url.is_empty() {
            out.push_str(&format!("  url: {}\n", check.url));
        }
    }
}

pub(super) fn render_pr_reviews(out: &mut String, reviews: &[PrReview]) {
    if reviews.is_empty() {
        out.push_str("no reviews\n");
        return;
    }
    for review in reviews {
        out.push_str(&format!(
            "=== review:{} [{}] by {} at {} ===\n",
            review.id, review.state, review.author, review.submitted_at
        ));
        if !review.body.is_empty() {
            out.push_str(&review.body);
            out.push('\n');
        }
    }
}

pub(super) fn render_pr_review_threads(out: &mut String, threads: &[PrReviewThread]) {
    if threads.is_empty() {
        out.push_str("no review threads\n");
        return;
    }
    for thread in threads {
        out.push_str(&format!(
            "=== thread:{} resolved={} outdated={} path={} line={} ===\n",
            thread.id,
            thread.is_resolved,
            thread.is_outdated,
            if thread.path.is_empty() {
                "-"
            } else {
                thread.path.as_str()
            },
            thread
                .line
                .map(|line| line.to_string())
                .unwrap_or_else(|| "-".to_string())
        ));
        for comment in &thread.comments {
            out.push_str(&format!(
                "--- comment:{} by {} ({}) ---\n{}\n",
                comment.id, comment.author, comment.updated_at, comment.body
            ));
        }
    }
}
#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn s(value: &str) -> String {
        value.to_string()
    }

    fn seed_non_ui_pr_repo(repo: &std::path::Path) {
        let has_head = gwt_core::process::hidden_command("git")
            .args(["rev-parse", "--verify", "HEAD"])
            .current_dir(repo)
            .output()
            .unwrap()
            .status
            .success();
        if !has_head {
            crate::cli::trusted_store::init_git_repo_with_origin(repo);
        }
        let has_base = gwt_core::process::hidden_command("git")
            .args(["rev-parse", "--verify", "refs/remotes/origin/develop"])
            .current_dir(repo)
            .output()
            .unwrap()
            .status
            .success();
        if !has_base {
            assert!(gwt_core::process::hidden_command("git")
                .args(["update-ref", "refs/remotes/origin/develop", "HEAD"])
                .current_dir(repo)
                .status()
                .unwrap()
                .success());
        }
    }

    fn seed_readable_pr_body(env: &mut crate::cli::TestEnv) {
        seed_non_ui_pr_repo(&env.repo_path);
        env.pr_quarantine_contexts.insert(
            7,
            PrQuarantineContext {
                number: 7,
                body: "User Verification Result: confirmed\n".to_string(),
                comments: Vec::new(),
            },
        );
    }

    fn seed_remote_pr_base(repo: &std::path::Path) {
        assert!(gwt_core::process::hidden_command("git")
            .args(["push", "origin", "HEAD:refs/heads/develop"])
            .current_dir(repo)
            .status()
            .unwrap()
            .success());
    }

    fn seeded_inventory_item() -> gwt_git::PrInventoryItem {
        gwt_git::PrInventoryItem {
            base_ref_name: "develop".to_string(),
            created_at: None,
            age_hours: None,
            auto_merge_enabled: false,
            merge_queue: None,
            required_status_checks_strict: None,
            check_counts: None,
            conflict: None,
            unresolved_review_threads: None,
            coderabbit_review_complete: None,
            held_as_draft: None,
            ready_to_promote_blocker: None,
            owner_issue_source: Some("head_branch".to_string()),
            number: 7,
            title: "CLI family split".to_string(),
            url: "https://example.com/pr/7".to_string(),
            is_draft: false,
            updated_at: None,
            mergeable: "MERGEABLE".to_string(),
            merge_state_status: "CLEAN".to_string(),
            ci_status: "SUCCESS".to_string(),
            review_status: "APPROVED".to_string(),
            body: String::new(),
            closing_issues: vec![],
            head_ref_name: "work/issue-7".to_string(),
            head_sha: None,
            is_cross_repository: None,
            lifecycle: "MERGE-CANDIDATE".to_string(),
            lifecycle_source: "observed".to_string(),
            stale: false,
            owner_issue_closed: false,
            owner_issue: Some(7),
            default_action: "propose merge".to_string(),
            dwell_hours: Some(5),
            stale_after_hours: 72,
            default_action_executable: false,
            default_action_operation: None,
            blocker: Some("owner_issue_closed".to_string()),
            fallback: Some(gwt_git::PR_FALLBACK_WHEN_NOT_EXECUTABLE.to_string()),
            unchanged_cycles: 2,
            escalate_after_cycles: 3,
            escalation_due: false,
            deferred_user_verification: None,
        }
    }

    fn seeded_pr() -> gwt_git::PrStatus {
        gwt_git::PrStatus {
            head_ref_name: String::new(),
            check_counts: None,
            number: 7,
            title: "CLI family split".to_string(),
            state: gwt_git::pr_status::PrState::Open,
            url: "https://example.com/pr/7".to_string(),
            created_at: None,
            ci_status: "SUCCESS".to_string(),
            mergeable: "MERGEABLE".to_string(),
            merge_state_status: "CLEAN".to_string(),
            review_status: "APPROVED".to_string(),
        }
    }

    fn seed_prepared_completion_pr(
        env: &mut crate::cli::TestEnv,
        repo: &std::path::Path,
        head_sha: &str,
    ) {
        let branch = gwt_git::Repository::open(repo)
            .unwrap()
            .current_branch()
            .unwrap()
            .unwrap();
        let value = serde_json::json!({
            "number": 7, "url": "https://example.com/pr/7", "state": "OPEN", "isDraft": false,
            "headRefName": branch, "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN",
            "statusCheckRollup": [{"status":"COMPLETED","conclusion":"SUCCESS"}],
            "body": "User Verification Result: n/a (autonomous)\nAgent Visual Check: n/a (no UI surface)\n"
        });
        let pr = gwt_git::pr_status::parse_pr_status_json(&value.to_string()).unwrap();
        let mut inventory = gwt_git::pr_status::parse_pr_inventory_json(
            &format!("[{value}]"),
            gwt_core::timestamp::UtcTimestamp::now(),
        )
        .unwrap()
        .remove(0);
        inventory.unresolved_review_threads = Some(0);
        inventory.coderabbit_review_complete = Some(true);
        env.seed_current_pr(Some(pr.clone()));
        env.seed_pr(7, pr);
        env.completion_prs.insert(
            7,
            gwt_git::pr_status::PrCompletionSnapshot {
                state: gwt_git::pr_status::PrState::Open,
                head_sha: head_sha.to_string(),
                inventory,
            },
        );
    }

    /// `pr.review_target.record` as the Session `session_id` runs it.
    pub(crate) fn record_review_target(
        env: &mut crate::cli::TestEnv,
        session_id: &str,
        number: u64,
    ) -> (i32, String) {
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            session_id,
        );
        let mut out = String::new();
        let code = run(env, PrCommand::ReviewTargetRecord { number }, &mut out)
            .expect("the operation answers");
        (code, out)
    }

    /// An open pull request from `head_ref` of this repository into develop.
    pub(crate) fn seed_alias_pr(
        env: &mut crate::cli::TestEnv,
        number: u64,
        head_ref: &str,
        head_sha: &str,
    ) {
        let mut pr = seeded_pr();
        pr.number = number;
        pr.head_ref_name = head_ref.to_string();
        env.seed_pr(number, pr);
        let mut inventory = seeded_inventory_item();
        inventory.number = number;
        env.completion_prs.insert(
            number,
            gwt_git::pr_status::PrCompletionSnapshot {
                state: gwt_git::pr_status::PrState::Open,
                head_sha: head_sha.to_string(),
                inventory,
            },
        );
        env.open_head_repositories.insert(number, s("owner/repo"));
    }

    #[test]
    fn issue_4979_create_checks_remote_only_commits_before_dispatch() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        let remote = temp.path().join("remote.git");
        let other = temp.path().join("other");
        std::fs::create_dir(&repo).unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(&repo);
        let git = |dir: &std::path::Path, args: &[&str]| {
            let output = gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        };
        git(temp.path(), &["init", "--bare", remote.to_str().unwrap()]);
        git(
            &repo,
            &["remote", "set-url", "origin", remote.to_str().unwrap()],
        );
        let branch = git(&repo, &["branch", "--show-current"]);
        git(
            &repo,
            &["push", "-u", "origin", &branch, "HEAD:refs/heads/develop"],
        );
        let identity = initialize_pr_generation_authority(&repo, "remote-head-session");
        persist_pr_generation_session(&repo, "remote-head-session", identity.clone());
        seed_pr_generation_work(&repo, "remote-head-session");
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "remote-head-session",
        );
        crate::cli::verification_record::save_plan(
            &repo,
            &crate::cli::verification_record::VerificationPlanRecord::from(
                crate::cli::verification_record::VerificationPlanData {
                    format_version: Some(1),
                    session_id: "remote-head-session".to_string(),
                    owner_number: Some(42),
                    execution_binding: Some(identity),
                    commands: vec!["git --version".to_string()],
                    derived: false,
                    surfaces: Vec::new(),
                    generated_outputs: Vec::new(),
                    quarantines: Vec::new(),
                    worktree_fingerprint: String::new(),
                    created_at: gwt_core::timestamp::UtcTimestamp::now(),
                    content_hash: String::new(),
                },
            ),
        )
        .unwrap();
        let (record, _) = crate::cli::verification_record::run_verification(
            &repo,
            "remote-head-session",
            &["git --version".to_string()],
        )
        .unwrap();
        git(
            temp.path(),
            &[
                "clone",
                "--branch",
                &branch,
                remote.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        );
        git(&other, &["config", "user.email", "other@example.com"]);
        git(&other, &["config", "user.name", "other"]);
        std::fs::create_dir(other.join(".gwt")).unwrap();
        std::fs::write(other.join(".gwt/note"), "bookkeeping").unwrap();
        git(&other, &["add", ".gwt/note"]);
        git(&other, &["commit", "-m", "chore(work): add bookkeeping"]);
        git(&other, &["push", "origin", &branch]);
        let mut env = crate::cli::TestEnv::new(repo.clone());
        env.seed_created_pr(seeded_pr());
        let command = PrCommand::CreateBody {
            base: s("develop"),
            head: None,
            title: s("fix: remote head"),
            body: s("User Verification Result: confirmed\n"),
            labels: vec![],
            draft: false,
        };
        let mut out = String::new();
        assert_eq!(
            run(&mut env, command.clone(), &mut out).unwrap(),
            0,
            "bookkeeping must pass: {out}"
        );
        assert_eq!(env.pr_create_call_log.len(), 1);
        std::fs::write(other.join("product.rs"), "pub fn changed() {}\n").unwrap();
        git(&other, &["add", "product.rs"]);
        git(&other, &["commit", "-m", "fix: unverified product"]);
        git(&other, &["push", "origin", &branch]);
        let product = git(&other, &["rev-parse", "HEAD"]);
        let retained_body = env.pr_create_call_log[0].body.clone();
        let retained = head_check::from_body(&retained_body).expect("creation retains comparison");
        assert_eq!(
            retained.verified_head,
            record.verified_head.clone().unwrap()
        );
        assert_eq!(retained.classification, "bookkeeping_or_base_sync");
        let audit_dir = crate::cli::trusted_store::trusted_dir_for_worktree(&repo).unwrap();
        assert!(std::fs::read_dir(audit_dir).unwrap().any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("pr-head-check-")));
        let mut pr = seeded_pr();
        pr.head_ref_name = branch.clone();
        env.seed_pr(7, pr);
        env.pr_quarantine_contexts.insert(
            7,
            PrQuarantineContext {
                number: 7,
                body: retained_body,
                comments: Vec::new(),
            },
        );
        out.clear();
        assert_eq!(
            run(&mut env, PrCommand::View { number: 7 }, &mut out).unwrap(),
            0
        );
        assert!(
            out.contains("classification=drift")
                && out.contains(&product)
                && out.contains(&retained.verified_head)
                && out.contains("issue.comment"),
            "{out}"
        );
        out.clear();
        assert_eq!(
            run(&mut env, command, &mut out).unwrap(),
            2,
            "unverified remote product must refuse: {out}"
        );
        assert_eq!(
            env.pr_create_call_log.len(),
            1,
            "refusal must precede GitHub mutation"
        );
        assert!(
            out.contains(&product) && out.contains("product.rs"),
            "{out}"
        );
        assert!(
            out.contains(record.verified_head.as_deref().unwrap()),
            "{out}"
        );
        assert!(
            out.contains("--ff-only") && out.contains("verify.run"),
            "{out}"
        );
    }

    pub(crate) fn persist_pr_generation_session(
        worktree: &std::path::Path,
        session_id: &str,
        identity: gwt_agent::ExecutionBindingIdentity,
    ) {
        let owner = crate::cli::execution_state::ExecutionOwnerKey {
            kind: crate::cli::execution_state::ExecutionOwnerKind::Issue,
            number: 42,
        };
        let branch = gwt_git::Repository::open(worktree)
            .expect("open PR fixture repository")
            .current_branch()
            .expect("read PR fixture branch")
            .expect("PR fixture has a branch");
        let mut session = gwt_agent::Session::new(worktree, branch, gwt_agent::AgentId::Codex);
        session.id = session_id.to_string();
        session.project_state_root = Some(worktree.to_path_buf());
        session.linked_issue_number = Some(owner.number);
        let binding = gwt_agent::SessionExecutionBinding {
            schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: session_id.to_string(),
            repo_hash: session.repo_hash.clone().expect("fixture repository hash"),
            owner_kind: owner.kind.as_str().to_string(),
            owner_number: owner.number,
            identity,
            capability_generation: 1,
        };
        session
            .set_execution_binding(Some(binding))
            .expect("bind PR authority Session");
        session
            .save(&gwt_core::paths::gwt_sessions_dir())
            .expect("persist PR authority Session");
    }

    fn seed_pr_generation_work(worktree: &std::path::Path, session_id: &str) {
        use gwt_core::workspace_projection::{
            save_workspace_work_items_projection_to_path, WorkEvent, WorkEventKind,
            WorkItemsProjection, WorkspaceExecutionContainerRef,
        };
        let branch = current_branch_name(worktree).expect("PR fixture branch");
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let mut event = WorkEvent::new(WorkEventKind::Start, "generation-delivery-work", now);
        event.owner = Some("Issue #42".to_string());
        event.agent_session_id = Some(session_id.to_string());
        event.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some(branch),
            worktree_path: Some(worktree.to_path_buf()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        let mut works = WorkItemsProjection::empty(now);
        works.apply_event(event);
        save_workspace_work_items_projection_to_path(
            &gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(worktree),
            &works,
        )
        .expect("seed canonical Work for PR authority Session");
    }

    fn enable_autonomous_pr_session(worktree: &std::path::Path, session_id: &str) {
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        let mut session =
            gwt_agent::Session::load(&sessions_dir.join(format!("{session_id}.toml")))
                .unwrap_or_else(|_| {
                    gwt_agent::Session::new(worktree, "work/fixture", gwt_agent::AgentId::Codex)
                });
        session.id = session_id.to_string();
        session.launch_route = gwt_agent::LaunchRoute::Autonomous;
        session.save(&sessions_dir).unwrap();
        assert!(gwt_core::process::hidden_command("git")
            .args(["update-ref", "refs/remotes/origin/develop", "HEAD"])
            .current_dir(worktree)
            .status()
            .unwrap()
            .success());
    }

    pub(crate) fn initialize_pr_generation_authority(
        worktree: &std::path::Path,
        session_id: &str,
    ) -> gwt_agent::ExecutionBindingIdentity {
        let owner = crate::cli::execution_state::ExecutionOwnerKey {
            kind: crate::cli::execution_state::ExecutionOwnerKind::Issue,
            number: 42,
        };
        crate::cli::execution_state::materialize_at_launch(
            worktree,
            owner.kind,
            owner.number,
            session_id,
            "launch",
            false,
        )
        .expect("materialize PR execution authority");
        crate::cli::execution_state::ensure_generation_ledger(
            worktree,
            owner,
            crate::cli::execution_state::LegacyActiveDisposition::Live,
        )
        .expect("materialize PR generation ledger");
        crate::cli::execution_state::current_execution_binding(worktree, owner)
            .expect("read PR generation authority")
            .expect("current PR generation binding")
    }

    fn ci_request_for(repo: &std::path::Path) -> ci_delivery::CiCreateRequest {
        let mut request = ci_delivery::tests::request();
        request.head = current_branch_name(repo).unwrap();
        let head = gwt_core::process::hidden_command("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(head.status.success());
        request.head_sha = String::from_utf8(head.stdout).unwrap().trim().into();
        request
    }

    fn seed_ci_delivery(env: &mut crate::cli::TestEnv, request: &ci_delivery::CiCreateRequest) {
        let mut evidence = ci_delivery::tests::snapshot();
        evidence.head = request.head.clone();
        evidence.head_sha = request.head_sha.clone();
        evidence.check_runs[0]["head_sha"] = serde_json::json!(request.head_sha);
        env.ci_delivery_snapshots = [evidence.clone(), evidence].into();
        let mut pr = seeded_pr();
        pr.head_ref_name = request.head.clone();
        env.seed_pr(pr.number, pr.clone());
        env.seed_created_pr(pr);
    }

    #[test]
    fn ci_creation_escapes_blocked_execution_with_unavailable_verification_lease() {
        use gwt_core::index_coordinator::{JobAdmission, JobPriority, TargetKey};
        use gwt_core::test_support::ScopedGwtHome;
        use std::time::Duration;
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _legacy = gwt_core::test_support::ScopedEnvOverride::unset(
            crate::autonomous_handoff::GWT_AUTONOMOUS_EXECUTION_ENV,
        );
        gwt_config::Settings::update_global(|settings| {
            settings.verification.slots = std::num::NonZeroU16::new(1);
            settings.verification.disk_budget_bytes = Some(0);
            Ok(())
        })
        .unwrap();
        let fixture = crate::cli::verification_record::tests::WorkEventGitFixture::tracked();
        let session_id = "ci-blocked-owner";
        let identity = initialize_pr_generation_authority(&fixture.repo, session_id);
        persist_pr_generation_session(&fixture.repo, session_id, identity);
        enable_autonomous_pr_session(&fixture.repo, session_id);
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let mut named =
            gwt_agent::Session::load(&sessions.join(format!("{session_id}.toml"))).unwrap();
        named.agent_name = Some("ミオ".into());
        named.save(&sessions).unwrap();
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            session_id,
        );
        let (failed, _) = crate::cli::verification_record::run_verification(
            &fixture.repo,
            session_id,
            &["git --gwt-intentionally-invalid-command".into()],
        )
        .unwrap();
        assert!(!failed.all_passed);
        crate::cli::execution_state::settle(
            &fixture.repo,
            session_id,
            crate::cli::execution_state::ExecutionSettlement::Blocked {
                reason: "verification admission unavailable".into(),
                missing_verification: Some("local matrix".into()),
            },
        )
        .unwrap();
        let mut env = crate::cli::TestEnv::new(fixture.repo.clone());
        env.client.seed(gwt_github::IssueSnapshot {
            author_login: None,
            number: gwt_github::IssueNumber(42),
            title: "delivery".into(),
            body: String::new(),
            labels: vec![],
            state: gwt_github::IssueState::Open,
            updated_at: gwt_github::UpdatedAt::new("2026-10-16T00:00:00Z"),
            comments: vec![],
        });
        env.client.fail_create_comment_after(0);
        crate::cli::operation_warnings::take();
        let mut request = ci_request_for(&fixture.repo);
        request.body = "User Verification Result: deferred (human verification pending)\nAgent Visual Check: n/a (no UI surface)\n".into();
        seed_ci_delivery(&mut env, &request);
        crate::cli::action_obligation::mark_from_prompt(
            &fixture.repo,
            session_id,
            "PRを作成してください",
        )
        .unwrap();
        let mut ordinary_out = String::new();
        assert_eq!(
            run(
                &mut env,
                PrCommand::CreateBody {
                    base: request.base.clone(),
                    head: Some(request.head.clone()),
                    title: request.title.clone(),
                    body: request.body.clone(),
                    labels: vec![],
                    draft: false,
                },
                &mut ordinary_out
            )
            .unwrap(),
            2,
            "{ordinary_out}"
        );
        assert!(
            ordinary_out.contains("pr.create_from_ci") && ordinary_out.contains("do not loop"),
            "{ordinary_out}"
        );
        let coordinator = crate::cli::verification_lease::open_coordinator().unwrap();
        let key = TargetKey::verification("other-repository", "other-worktree");
        let JobAdmission::Owner(holder) = coordinator
            .request_job(&key, JobPriority::ManualRebuild, Duration::from_secs(1))
            .unwrap()
        else {
            panic!("isolated holder must be admitted");
        };
        let lease = holder
            .acquire_heavy_with_ttl(Duration::from_secs(1), Duration::from_secs(60))
            .unwrap();
        let Err(refusal) = crate::cli::verification_lease::admission::admit(
            &mut env,
            &fixture.repo,
            None,
            Duration::ZERO,
            |_| String::new(),
        ) else {
            panic!("real lease is unavailable");
        };
        assert!(refusal.to_string().contains("deferred"), "{refusal}");
        let trusted = crate::cli::trusted_store::trusted_dir_for_worktree(&fixture.repo).unwrap();
        let protected = [
            trusted.join("execution-control.json"),
            trusted.join("verification-run.json"),
            crate::cli::execution_state::state_path(&fixture.repo),
            crate::cli::verification_record::state_path(&fixture.repo),
            gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
            coordinator
                .heavy_ticket_path_for_lease(lease.id())
                .unwrap()
                .unwrap(),
        ];
        let before = protected
            .iter()
            .map(std::fs::read)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let mut out = String::new();
        assert_eq!(
            run(&mut env, PrCommand::CreateFromCi(request.clone()), &mut out).unwrap(),
            0,
            "{out}"
        );
        assert_eq!(env.pr_create_call_log.len(), 1);
        assert!(!env.pr_create_call_log[0].draft);
        // Issue #7697 AC-5: this operation leaves auto-merge to the merge
        // automation, which arms a reviewed PR only after its PASS verdict.
        assert!(env.pr_auto_merge_call_log.is_empty());
        assert_eq!(
            env.pr_create_call_log[0].head.as_deref(),
            Some(request.head.as_str())
        );
        assert!(out.contains("CI delivery audit"), "{out}");
        assert!(out.contains("https://example.com/pr/7"), "{out}");
        assert!(
            out.contains("warning:") && out.contains("injected create_comment failure"),
            "{out}"
        );
        let mut warnings = crate::cli::operation_warnings::take();
        // pr-management FR-007: this body has no section on own decisions.
        warnings.retain(|warning| warning.code != "own_decisions_not_said");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert_eq!(warnings[0].code, "named_issue_history_recording_skipped");
        assert!(warnings[0].message.contains("PR #7"));
        assert!(crate::cli::action_obligation::open_kinds(&fixture.repo, session_id).is_empty());
        assert_eq!(
            protected
                .iter()
                .map(std::fs::read)
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
            before
        );
        assert!(
            !crate::cli::verification_record::load(&fixture.repo)
                .unwrap()
                .unwrap()
                .all_passed
        );
        assert_eq!(
            crate::cli::execution_state::load(&fixture.repo)
                .unwrap()
                .unwrap()
                .status,
            crate::cli::execution_state::ExecutionControlStatus::Blocked
        );
        assert_eq!(
            coordinator
                .heavy_lease_status()
                .unwrap()
                .lease_id
                .as_deref(),
            Some(lease.id())
        );
    }

    #[test]
    fn ci_creation_preserves_authority_permission_ui_and_head_movement_gates() {
        use gwt_core::test_support::ScopedGwtHome;
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let fixture = crate::cli::verification_record::tests::WorkEventGitFixture::tracked();
        let session_id = "ci-negative-owner";
        let identity = initialize_pr_generation_authority(&fixture.repo, session_id);
        persist_pr_generation_session(&fixture.repo, session_id, identity);
        enable_autonomous_pr_session(&fixture.repo, session_id);
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            session_id,
        );
        let request = ci_request_for(&fixture.repo);
        let mut env = crate::cli::TestEnv::new(fixture.repo.clone());
        let mut out = String::new();
        seed_ci_delivery(&mut env, &request);
        env.ci_delivery_snapshots[1].head_sha = "c".repeat(40);
        assert_eq!(
            run(&mut env, PrCommand::CreateFromCi(request.clone()), &mut out).unwrap(),
            2,
            "{out}"
        );
        seed_ci_delivery(&mut env, &request);
        env.ci_delivery_snapshots[0].changed_files = vec!["crates/gwt/web/app.js".into()];
        assert_eq!(
            run(&mut env, PrCommand::CreateFromCi(request.clone()), &mut out).unwrap(),
            2,
            "{out}"
        );
        seed_ci_delivery(&mut env, &request);
        let mut forged = request.clone();
        forged.body = "User Verification Result: confirmed".into();
        assert_eq!(
            run(&mut env, PrCommand::CreateFromCi(forged), &mut out).unwrap(),
            2,
            "{out}"
        );
        seed_ci_delivery(&mut env, &request);
        let mut deferred = request.clone();
        deferred.body = "User Verification Result: rejected(requested check failed)".into();
        assert_eq!(
            run(&mut env, PrCommand::CreateFromCi(deferred), &mut out).unwrap(),
            2,
            "{out}"
        );
        assert!(env.pr_create_call_log.is_empty(), "{out}");
        seed_ci_delivery(&mut env, &request);
        {
            let _foreign = gwt_core::test_support::ScopedEnvOverride::set(
                gwt_agent::GWT_SESSION_ID_ENV,
                "foreign-ci-session",
            );
            assert_eq!(
                run(&mut env, PrCommand::CreateFromCi(request.clone()), &mut out).unwrap(),
                2,
                "{out}"
            );
        }
        crate::cli::permission_readiness::record_prompt_regression(
            &fixture.repo,
            "issue",
            42,
            session_id,
            "codex",
            7,
        )
        .unwrap();
        seed_ci_delivery(&mut env, &request);
        assert_eq!(
            run(&mut env, PrCommand::CreateFromCi(request), &mut out).unwrap(),
            2,
            "{out}"
        );
        assert!(
            env.pr_create_call_log.is_empty(),
            "every refusal occurs before external creation"
        );
    }

    #[test]
    fn ci_creation_allows_registered_pm_to_nominate_another_producing_head() {
        use gwt_core::test_support::ScopedGwtHome;
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let fixture = crate::cli::verification_record::tests::WorkEventGitFixture::tracked();
        let git = |args: &[&str]| {
            let output = gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(&fixture.repo)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        // These are disposable fixture repositories, never the agent checkout.
        git(&["branch", "-m", "work/issue-42"]);
        git(&["push", "-q", "origin", "work/issue-42"]);
        let producer = "ci-proxy-producer";
        let identity = initialize_pr_generation_authority(&fixture.repo, producer);
        persist_pr_generation_session(&fixture.repo, producer, identity);
        enable_autonomous_pr_session(&fixture.repo, producer);
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let mut named =
            gwt_agent::Session::load(&sessions.join(format!("{producer}.toml"))).unwrap();
        named.agent_name = Some("ミオ".into());
        named.save(&sessions).unwrap();
        crate::cli::execution_state::settle(
            &fixture.repo,
            producer,
            crate::cli::execution_state::ExecutionSettlement::Blocked {
                reason: "local verification unavailable".into(),
                missing_verification: None,
            },
        )
        .unwrap();
        crate::cli::action_obligation::mark_from_prompt(
            &fixture.repo,
            producer,
            "PRを作成してください",
        )
        .unwrap();
        let pm_path = crate::pm_registry::pm_worktree_path_for_repo_path(&fixture.repo);
        std::fs::create_dir_all(pm_path.parent().unwrap()).unwrap();
        git(&[
            "worktree",
            "add",
            "--detach",
            "-q",
            pm_path.to_str().unwrap(),
            "HEAD",
        ]);
        let pm_id = "ci-registered-pm";
        let prefs = crate::pm_registry::PmPrefs {
            registration: Some(crate::pm_registry::PmRegistration {
                session_id: pm_id.into(),
                agent_id: "codex".into(),
                worktree_path: pm_path.to_str().unwrap().into(),
                created_at: None,
                consecutive_crashes: 0,
                next_not_before: None,
            }),
            ..Default::default()
        };
        crate::pm_registry::save_pm_prefs(
            &crate::pm_registry::pm_prefs_path_for_repo_path(&fixture.repo),
            &prefs,
        )
        .unwrap();
        let _pm =
            gwt_core::test_support::ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, pm_id);
        let request = ci_request_for(&fixture.repo);
        let protected = [
            crate::cli::execution_state::state_path(&fixture.repo),
            gwt_core::paths::gwt_sessions_dir().join(format!("{producer}.toml")),
        ];
        let before = protected
            .iter()
            .map(std::fs::read)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let mut env = crate::cli::TestEnv::new(pm_path.clone());
        seed_ci_delivery(&mut env, &request);
        env.client.seed(gwt_github::IssueSnapshot {
            author_login: None,
            number: gwt_github::IssueNumber(42),
            title: "delivery".into(),
            body: String::new(),
            labels: vec![],
            state: gwt_github::IssueState::Open,
            updated_at: gwt_github::UpdatedAt::new("2026-10-16T00:00:00Z"),
            comments: vec![],
        });
        let mut out = String::new();
        assert_eq!(
            run(&mut env, PrCommand::CreateFromCi(request.clone()), &mut out).unwrap(),
            0,
            "{out}"
        );
        assert_eq!(
            env.pr_create_call_log[0].head.as_deref(),
            Some("work/issue-42")
        );
        assert!(!env.pr_create_call_log[0].draft);
        assert!(env.pr_create_call_log[0]
            .body
            .lines()
            .any(|line| line.trim() == "— Codex"));
        assert!(env
            .client
            .comments(gwt_github::IssueNumber(42))
            .iter()
            .any(|comment| comment.body.contains("が PR #7 を作成")));
        assert_eq!(
            protected
                .iter()
                .map(std::fs::read)
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
            before
        );
        assert_eq!(
            crate::cli::action_obligation::open_kinds(&fixture.repo, producer),
            vec![crate::cli::action_obligation::ObligationKind::Pr],
            "PM cannot settle another Session's obligation"
        );
        assert!(crate::cli::verification_record::load(&pm_path)
            .unwrap()
            .is_none());
        crate::cli::permission_readiness::record_prompt_regression(
            &fixture.repo,
            "issue",
            42,
            producer,
            "codex",
            9,
        )
        .unwrap();
        seed_ci_delivery(&mut env, &request);
        assert_eq!(
            run(&mut env, PrCommand::CreateFromCi(request), &mut out).unwrap(),
            2,
            "{out}"
        );
        assert_eq!(
            env.pr_create_call_log.len(),
            1,
            "producer permission blocker forbids proxy creation"
        );
    }

    fn assert_pr_mutations_refuse_without_caller_authority(
        worktree: &std::path::Path,
        session_id: Option<&str>,
    ) {
        let _session = match session_id {
            Some(session_id) => gwt_core::test_support::ScopedEnvOverride::set(
                gwt_agent::GWT_SESSION_ID_ENV,
                session_id,
            ),
            None => gwt_core::test_support::ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV),
        };
        let mut env = crate::cli::TestEnv::new(worktree.to_path_buf());
        env.seed_pr(7, seeded_pr());
        env.seed_created_pr(seeded_pr());
        let mutations = [
            PrCommand::CreateBody {
                base: s("develop"),
                head: None,
                title: s("ready"),
                body: s("body"),
                labels: vec![],
                draft: false,
            },
            PrCommand::EditBody {
                number: 7,
                base: None,
                title: Some(s("updated")),
                body: None,
                add_labels: vec![],
            },
            PrCommand::Ready { number: 7 },
        ];
        for mutation in mutations {
            let mut out = String::new();
            let code = run(&mut env, mutation, &mut out).expect("run PR mutation gate");
            assert_eq!(code, 2, "unauthorized PR mutation was not refused: {out}");
            assert!(
                out.contains("authority"),
                "refusal must describe the caller authority requirement without reflecting identity: {out}"
            );
            if session_id.is_none() || session_id == Some("session-foreign-secret") {
                assert!(out.contains("session-current"), "{out}");
                assert!(out.contains("execution.adopt"), "{out}");
            }
        }
        assert!(env.pr_create_call_log.is_empty(), "create reached GitHub");
        assert!(env.pr_edit_call_log.is_empty(), "edit reached GitHub");
        assert!(env.pr_ready_call_log.is_empty(), "ready reached GitHub");
    }

    #[test]
    fn pr_mutations_fail_closed_for_missing_or_foreign_generation_session() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let worktree = tempfile::tempdir().expect("PR authority repository");
        crate::cli::trusted_store::init_git_repo_with_origin(worktree.path());
        let identity = initialize_pr_generation_authority(worktree.path(), "session-current");
        persist_pr_generation_session(worktree.path(), "session-current", identity.clone());
        persist_pr_generation_session(worktree.path(), "session-foreign-secret", identity);

        assert_pr_mutations_refuse_without_caller_authority(worktree.path(), None);
        assert_pr_mutations_refuse_without_caller_authority(
            worktree.path(),
            Some("session-foreign-secret"),
        );
    }

    #[test]
    fn pr_mutations_fail_closed_for_missing_or_stale_durable_session_binding() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let worktree = tempfile::tempdir().expect("PR authority repository");
        crate::cli::trusted_store::init_git_repo_with_origin(worktree.path());
        let mut identity = initialize_pr_generation_authority(worktree.path(), "session-current");

        assert_pr_mutations_refuse_without_caller_authority(
            worktree.path(),
            Some("session-current"),
        );

        identity.binding_id.push_str("-stale");
        persist_pr_generation_session(worktree.path(), "session-current", identity);
        assert_pr_mutations_refuse_without_caller_authority(
            worktree.path(),
            Some("session-current"),
        );
    }

    #[test]
    fn pr_mutations_fail_closed_when_execution_authority_is_unreadable() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let worktree = tempfile::tempdir().expect("PR authority repository");
        crate::cli::trusted_store::init_git_repo_with_origin(worktree.path());
        let identity = initialize_pr_generation_authority(worktree.path(), "session-current");
        persist_pr_generation_session(worktree.path(), "session-current", identity);
        let trusted_record = crate::cli::trusted_store::trusted_dir_for_worktree(worktree.path())
            .expect("trusted worktree directory")
            .join("execution-control.json");
        std::fs::remove_file(&trusted_record).expect("remove readable trusted authority");
        std::fs::create_dir(&trusted_record).expect("replace authority with unreadable directory");
        assert!(
            crate::cli::execution_state::pr_handoff_refusal(worktree.path(), false).is_some(),
            "the PR-specific mutation gate itself must fail closed on an authority read error",
        );

        assert_pr_mutations_refuse_without_caller_authority(
            worktree.path(),
            Some("session-current"),
        );
    }

    /// Issue #4850 AC-1/AC-2/AC-3: with `works.lock` held by someone else,
    /// `pr.edit` still returns `ok` for the committed GitHub update when the
    /// metadata deadline expires, carries a warning naming the holder and skipped
    /// recording, and records nothing; with the lock free it records the PR
    /// metadata exactly as before.
    #[test]
    fn issue_4850_pr_edit_returns_with_a_warning_when_the_work_items_lock_is_held() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let worktree = tempfile::tempdir().expect("PR authority repository");
        crate::cli::trusted_store::init_git_repo_with_origin(worktree.path());
        let identity = initialize_pr_generation_authority(worktree.path(), "session-current");
        persist_pr_generation_session(worktree.path(), "session-current", identity);
        seed_pr_generation_work(worktree.path(), "session-current");
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "session-current",
        );
        let mut env = crate::cli::TestEnv::new(worktree.path().to_path_buf());
        env.seed_pr(7, seeded_pr());
        seed_readable_pr_body(&mut env);
        env.seed_created_pr(seeded_pr());
        // The edited PR is the current branch's PR, so the Work link holds.
        env.seed_current_pr(Some(seeded_pr()));
        crate::cli::operation_warnings::take();
        let works_path =
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(worktree.path());
        let recorded_pr_number = |works_path: &std::path::Path| {
            gwt_core::workspace_projection::load_workspace_work_items_from_path(works_path)
                .expect("read works")
                .expect("works seeded")
                .work_items
                .iter()
                .flat_map(|item| item.execution_containers.iter())
                .find_map(|container| container.pr_number)
        };
        assert_eq!(recorded_pr_number(&works_path), None);

        // Keep the existing short metadata budget, but expire it only after
        // observing real contention rather than spending host time waiting.
        let start = std::time::Instant::now();
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(start);
        let budget = std::time::Duration::from_millis(300);
        PR_METADATA_RECORD_DEADLINE_OVERRIDE.with(|cell| cell.set(Some(budget)));
        let holder = gwt_core::operation_deadline::NamedFileLock::acquire(
            &works_path.with_extension("lock"),
            "pm.refresh",
        )
        .expect("hold the Work items lock");
        let (release, released) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            // test-hygiene: allow-wall-clock-deadline Release a stuck fixture lock if its notification is lost; never decides success.
            let requested = released.recv_timeout(gwt_core::deadline_budget::HANG_GUARD);
            holder.unlock().expect("release the Work items lock");
            requested
        });
        let expired_clock = std::rc::Rc::new(std::cell::RefCell::new(None));
        let on_contention = expired_clock.clone();
        let _contention = gwt_core::operation_deadline::ScopedNamedLockContentionObserver::set(
            &works_path.with_extension("lock"),
            move || {
                let expiry = gwt_core::operation_deadline::current().expect("metadata deadline");
                assert_eq!(expiry, start + budget);
                assert_eq!(gwt_core::operation_deadline::now(), start);
                on_contention.replace(Some(
                    gwt_core::operation_deadline::ScopedOperationClock::set(expiry),
                ));
            },
        );
        let mut out = String::new();
        let code = run(
            &mut env,
            PrCommand::EditBody {
                number: 7,
                base: None,
                title: Some(s("updated")),
                body: None,
                add_labels: vec![s("auto-merge")],
            },
            &mut out,
        )
        .expect("edit returns instead of hanging");
        PR_METADATA_RECORD_DEADLINE_OVERRIDE.with(|cell| cell.set(None));
        assert_eq!(code, 0, "the remote mutation succeeded: {out}");
        assert!(
            expired_clock.borrow().is_some(),
            "observe real Work items lock contention before expiry"
        );
        assert_eq!(env.pr_edit_call_log.len(), 1, "GitHub was updated first");
        let warnings = crate::cli::operation_warnings::take();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert_eq!(warnings[0].code, WORK_PR_METADATA_RECORDING_SKIPPED);
        let message = &warnings[0].message;
        assert!(message.contains("PR #7"), "{message}");
        assert!(message.contains("recording was skipped"), "{message}");
        assert!(
            message.contains(&format!("pid={}", std::process::id())),
            "AC-2: the holder pid is named: {message}"
        );
        assert!(
            message.contains("operation=pm.refresh"),
            "AC-2: the holder operation: {message}"
        );
        assert!(
            message.contains("acquired_at="),
            "AC-2: since when: {message}"
        );
        assert!(message.contains("deadline expired"), "{message}");
        assert!(out.contains("updated pull request"), "{out}");
        assert!(
            out.contains("warning:") && out.contains("recording was skipped"),
            "the text surface says it too: {out}"
        );
        assert_eq!(
            recorded_pr_number(&works_path),
            None,
            "nothing was recorded while the lock was held"
        );
        release.send(()).expect("request Work items lock release");
        holder
            .join()
            .expect("Work items lock watchdog")
            .expect("Work items lock released before hang guard");

        // Lock free: the same edit records the PR on the Work as today.
        env.pr_edit_call_log.clear();
        let mut out = String::new();
        let code = run(
            &mut env,
            PrCommand::EditBody {
                number: 7,
                base: None,
                title: Some(s("updated again")),
                body: None,
                add_labels: vec![],
            },
            &mut out,
        )
        .expect("edit with the lock free");
        assert_eq!(code, 0, "{out}");
        assert!(crate::cli::operation_warnings::take().is_empty());
        assert!(!out.contains("warning:"), "{out}");
        assert_eq!(recorded_pr_number(&works_path), Some(7));
    }

    #[test]
    fn pr_mutations_allow_the_exact_current_generation_session() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let worktree = tempfile::tempdir().expect("PR authority repository");
        crate::cli::trusted_store::init_git_repo_with_origin(worktree.path());
        let identity = initialize_pr_generation_authority(worktree.path(), "session-current");
        persist_pr_generation_session(worktree.path(), "session-current", identity.clone());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let mut named = gwt_agent::Session::load(&sessions.join("session-current.toml")).unwrap();
        named.agent_name = Some("ミオ".into());
        named.save(&sessions).unwrap();
        seed_pr_generation_work(worktree.path(), "session-current");
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "session-current",
        );
        let mut env = crate::cli::TestEnv::new(worktree.path().to_path_buf());
        env.seed_pr(7, seeded_pr());
        seed_readable_pr_body(&mut env);
        env.seed_created_pr(seeded_pr());
        env.client.seed(gwt_github::IssueSnapshot {
            author_login: None,
            number: gwt_github::IssueNumber(42),
            title: "delivery".into(),
            body: String::new(),
            labels: vec![],
            state: gwt_github::IssueState::Open,
            updated_at: gwt_github::UpdatedAt::new("2026-10-16T00:00:00Z"),
            comments: vec![],
        });
        env.client.fail_create_comment_after(0);
        crate::cli::operation_warnings::take();
        crate::cli::action_obligation::mark_from_prompt(
            worktree.path(),
            "session-current",
            "PRを作成してください",
        )
        .unwrap();

        crate::cli::verification_record::save_plan(
            worktree.path(),
            &crate::cli::verification_record::VerificationPlanRecord::from(
                crate::cli::verification_record::VerificationPlanData {
                    format_version: Some(1),
                    session_id: "session-current".to_string(),
                    owner_number: Some(42),
                    execution_binding: Some(identity),
                    commands: vec!["git --version".to_string()],
                    derived: false,
                    surfaces: Vec::new(),
                    generated_outputs: Vec::new(),
                    quarantines: Vec::new(),
                    worktree_fingerprint: String::new(),
                    created_at: gwt_core::timestamp::UtcTimestamp::now(),
                    content_hash: String::new(),
                },
            ),
        )
        .expect("save generation-bound verification plan");
        crate::cli::verification_record::run_verification(
            worktree.path(),
            "session-current",
            &["git --version".to_string()],
        )
        .expect("run generation-bound verification");

        let mut out = String::new();
        assert_eq!(
            run(
                &mut env,
                PrCommand::CreateBody {
                    base: s("develop"),
                    head: None,
                    title: s("ready"),
                    body: s("body"),
                    labels: vec![],
                    draft: false,
                },
                &mut out,
            )
            .expect("create Ready as exact current Session"),
            0,
            "{out}",
        );
        assert_eq!(env.pr_create_call_log.len(), 1);
        assert!(
            out.contains("created pull request") && out.contains("https://example.com/pr/7"),
            "{out}"
        );
        assert!(
            out.contains("warning:") && out.contains("injected create_comment failure"),
            "{out}"
        );
        let warnings = crate::cli::operation_warnings::take();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert_eq!(warnings[0].code, "named_issue_history_recording_skipped");
        assert!(warnings[0].message.contains("PR #7"));
        assert!(
            crate::cli::action_obligation::open_kinds(worktree.path(), "session-current")
                .is_empty()
        );
        out.clear();
        assert_eq!(
            run(
                &mut env,
                PrCommand::EditBody {
                    number: 7,
                    base: None,
                    title: Some(s("updated")),
                    body: None,
                    add_labels: vec![],
                },
                &mut out,
            )
            .expect("edit as exact current Session"),
            0,
            "{out}",
        );

        out.clear();
        assert_eq!(
            run(&mut env, PrCommand::Ready { number: 7 }, &mut out)
                .expect("mark PR ready as exact current Session"),
            0,
            "{out}",
        );

        assert_eq!(env.pr_create_call_log.len(), 1);
        assert_eq!(env.pr_edit_call_log.len(), 1);
        assert_eq!(env.pr_ready_call_log, vec![7]);
    }

    /// SPEC #3248 FR-243 (Issue #4545 AC-4): a trusted No Action is a
    /// successful *non*-delivery, so it must not open the Ready PR gate.
    ///
    /// The distinction matters because No Action releases Stop, exactly like
    /// `execution.complete` does. If it also released the PR gate, a session
    /// that proved it had nothing to deliver could ready a PR with no
    /// verification evidence behind it at all.
    #[test]
    fn a_no_action_never_opens_the_ready_pr_gate() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let worktree = tempfile::tempdir().expect("no-action PR authority repository");
        crate::cli::trusted_store::init_git_repo_with_origin(worktree.path());
        assert!(gwt_core::process::hidden_command("git")
            .args(["update-ref", "refs/remotes/origin/develop", "HEAD"])
            .current_dir(worktree.path())
            .status()
            .unwrap()
            .success());
        let identity = initialize_pr_generation_authority(worktree.path(), "session-no-action");
        persist_pr_generation_session(worktree.path(), "session-no-action", identity);
        seed_pr_generation_work(worktree.path(), "session-no-action");
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "session-no-action",
        );

        assert!(matches!(
            crate::cli::delivered_owner::record_no_action(
                worktree.path(),
                "session-no-action",
                "issue #42 was already delivered before this launch",
            )
            .expect("record No Action for a delivered owner"),
            crate::cli::delivered_owner::NoActionOutcome::Recorded(_)
        ));

        let refusal = crate::cli::execution_state::pr_handoff_refusal(worktree.path(), true)
            .expect("a No Action must not satisfy the Ready PR gate");
        assert!(
            refusal.contains("PR handoff refused"),
            "the Ready gate still refuses for want of verification evidence: {refusal}"
        );
        // Edits remain available: No Action changed no PR authority, only
        // the Stop and obligation state.
        assert_eq!(
            crate::cli::execution_state::pr_handoff_refusal(worktree.path(), false),
            None,
            "No Action must not tighten the unrelated edit path either"
        );
    }

    #[test]
    fn pr_mutations_allow_the_exact_completed_generation_session() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let worktree = tempfile::tempdir().expect("completed PR authority repository");
        crate::cli::trusted_store::init_git_repo_with_origin(worktree.path());
        let identity = initialize_pr_generation_authority(worktree.path(), "session-completed");
        persist_pr_generation_session(worktree.path(), "session-completed", identity);
        seed_pr_generation_work(worktree.path(), "session-completed");
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "session-completed",
        );
        assert!(matches!(
            crate::cli::execution_state::settle(
                worktree.path(),
                "session-completed",
                crate::cli::execution_state::ExecutionSettlement::Completed,
            )
            .expect("settle completed PR generation"),
            crate::cli::execution_state::SettleResult::Settled(_)
        ));
        let mut env = crate::cli::TestEnv::new(worktree.path().to_path_buf());
        env.seed_pr(7, seeded_pr());
        seed_readable_pr_body(&mut env);
        env.seed_created_pr(seeded_pr());

        let mut out = String::new();
        assert_eq!(
            run(
                &mut env,
                PrCommand::CreateBody {
                    base: s("develop"),
                    head: None,
                    title: s("completed handoff"),
                    body: s("User Verification Result: confirmed\n"),
                    labels: vec![],
                    draft: false,
                },
                &mut out,
            )
            .expect("create PR from completed generation"),
            0,
            "{out}",
        );
        out.clear();
        assert_eq!(
            run(
                &mut env,
                PrCommand::EditBody {
                    number: 7,
                    base: None,
                    title: Some(s("completed update")),
                    body: None,
                    add_labels: vec![],
                },
                &mut out,
            )
            .expect("edit PR from completed generation"),
            0,
            "{out}",
        );
        out.clear();
        assert_eq!(
            run(&mut env, PrCommand::Ready { number: 7 }, &mut out)
                .expect("mark PR ready from completed generation"),
            0,
            "{out}",
        );

        assert_eq!(env.pr_create_call_log.len(), 1);
        assert_eq!(env.pr_edit_call_log.len(), 1);
        assert_eq!(env.pr_ready_call_log, vec![7]);
    }

    #[test]
    fn completed_ready_requires_the_exact_verification_receipt() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let worktree = tempfile::tempdir().expect("completed receipt repository");
        crate::cli::trusted_store::init_git_repo_with_origin(worktree.path());
        let identity = initialize_pr_generation_authority(worktree.path(), "session-receipt");
        persist_pr_generation_session(worktree.path(), "session-receipt", identity.clone());
        enable_autonomous_pr_session(worktree.path(), "session-receipt");
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "session-receipt",
        );
        crate::cli::verification_record::save_plan(
            worktree.path(),
            &crate::cli::verification_record::VerificationPlanRecord::from(
                crate::cli::verification_record::VerificationPlanData {
                    format_version: Some(1),
                    session_id: "session-receipt".to_string(),
                    owner_number: Some(42),
                    execution_binding: Some(identity),
                    commands: vec!["git --version".to_string()],
                    derived: false,
                    worktree_fingerprint: String::new(),
                    surfaces: Vec::new(),
                    generated_outputs: Vec::new(),
                    quarantines: Vec::new(),
                    created_at: gwt_core::timestamp::UtcTimestamp::now(),
                    content_hash: String::new(),
                },
            ),
        )
        .expect("save receipt plan");
        let (verification, _) = crate::cli::verification_record::run_verification(
            worktree.path(),
            "session-receipt",
            &["git --version".to_string()],
        )
        .expect("run receipt verification");
        let completion = crate::cli::execution_state::ExecutionCompletionEvidence {
            verification_record_id: verification.record_id.clone(),
            verification_run_hash: verification.content_hash.clone(),
            verification_plan_hash: verification.verification_plan_hash.clone(),
            used_typed_quarantine: false,
        };
        assert!(matches!(
            crate::cli::execution_state::settle(
                worktree.path(),
                "session-receipt",
                crate::cli::execution_state::ExecutionSettlement::CompletedWithEvidence {
                    evidence: completion,
                },
            )
            .expect("settle with completion receipt"),
            crate::cli::execution_state::SettleResult::Settled(_)
        ));

        let mut env = crate::cli::TestEnv::new(worktree.path().to_path_buf());
        env.seed_pr(7, seeded_pr());
        seed_readable_pr_body(&mut env);
        env.pr_quarantine_contexts.get_mut(&7).unwrap().body =
            "User Verification Result: n/a (autonomous)\n".to_string();
        let mut out = String::new();
        assert_eq!(
            run(&mut env, PrCommand::Ready { number: 7 }, &mut out).unwrap(),
            0,
            "{out}"
        );

        let mut replacement = crate::cli::verification_record::load(worktree.path())
            .unwrap()
            .unwrap();
        replacement.record_id = "vrr-replacement".to_string();
        crate::cli::verification_record::save(worktree.path(), &replacement).unwrap();
        out.clear();
        assert_eq!(
            run(&mut env, PrCommand::Ready { number: 7 }, &mut out).unwrap(),
            2,
            "{out}"
        );
        assert!(out.contains("completion verification evidence"), "{out}");
        assert_eq!(
            env.pr_ready_call_log,
            vec![7],
            "replacement record must not reach GitHub"
        );
    }

    #[test]
    fn manual_active_create_rejects_verification_replacement_before_dispatch() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let worktree = tempfile::tempdir().unwrap();
        seed_non_ui_pr_repo(worktree.path());
        let session_id = "manual-active-head-4979";
        let identity = initialize_pr_generation_authority(worktree.path(), session_id);
        persist_pr_generation_session(worktree.path(), session_id, identity.clone());
        seed_pr_generation_work(worktree.path(), session_id);
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            session_id,
        );
        crate::cli::verification_record::save_plan(
            worktree.path(),
            &crate::cli::verification_record::VerificationPlanRecord::from(
                crate::cli::verification_record::VerificationPlanData {
                    format_version: Some(1),
                    session_id: session_id.to_string(),
                    owner_number: Some(42),
                    execution_binding: Some(identity),
                    commands: vec!["git --version".to_string()],
                    derived: false,
                    worktree_fingerprint: String::new(),
                    surfaces: Vec::new(),
                    generated_outputs: Vec::new(),
                    quarantines: Vec::new(),
                    created_at: gwt_core::timestamp::UtcTimestamp::now(),
                    content_hash: String::new(),
                },
            ),
        )
        .unwrap();
        let (original, _) = crate::cli::verification_record::run_verification(
            worktree.path(),
            session_id,
            &["git --version".to_string()],
        )
        .unwrap();
        let repo = worktree.path().to_path_buf();
        let mut replacement = original;
        replacement.record_id = "manual-active-replacement".to_string();
        replacement.all_passed = false;
        crate::cli::trusted_store::set_write_lease_acquired_hook(move || {
            crate::cli::verification_record::save(&repo, &replacement).unwrap();
        });
        let mut env = crate::cli::TestEnv::new(worktree.path().to_path_buf());
        env.seed_created_pr(seeded_pr());
        let error = run(
            &mut env,
            PrCommand::CreateBody {
                base: s("develop"),
                head: None,
                title: s("fix: manual active head"),
                body: s("User Verification Result: confirmed\n"),
                labels: Vec::new(),
                draft: false,
            },
            &mut String::new(),
        )
        .expect_err("manual Ready create must reject a replaced verification snapshot");
        assert!(
            error
                .to_string()
                .contains("changed before external dispatch"),
            "{error}"
        );
        assert!(
            env.pr_create_call_log.is_empty(),
            "replacement must not reach GitHub"
        );
    }

    #[test]
    fn ready_dispatch_rejects_verification_record_substitution() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let worktree = tempfile::tempdir().expect("verification guard repository");
        crate::cli::trusted_store::init_git_repo_with_origin(worktree.path());
        let identity = initialize_pr_generation_authority(worktree.path(), "session-guard");
        crate::cli::verification_record::save_plan(
            worktree.path(),
            &crate::cli::verification_record::VerificationPlanRecord::from(
                crate::cli::verification_record::VerificationPlanData {
                    format_version: Some(1),
                    session_id: "session-guard".to_string(),
                    owner_number: Some(42),
                    execution_binding: Some(identity),
                    commands: vec!["git --version".to_string()],
                    derived: false,
                    worktree_fingerprint: String::new(),
                    surfaces: Vec::new(),
                    generated_outputs: Vec::new(),
                    quarantines: Vec::new(),
                    created_at: gwt_core::timestamp::UtcTimestamp::now(),
                    content_hash: String::new(),
                },
            ),
        )
        .unwrap();
        let (original, _) = crate::cli::verification_record::run_verification(
            worktree.path(),
            "session-guard",
            &["git --version".to_string()],
        )
        .unwrap();
        let completion = crate::cli::execution_state::ExecutionCompletionEvidence {
            verification_record_id: original.record_id.clone(),
            verification_run_hash: original.content_hash.clone(),
            verification_plan_hash: original.verification_plan_hash.clone(),
            used_typed_quarantine: false,
        };
        let guard = VerificationMutationGuard {
            session_id: "session-guard".to_string(),
            owner_number: Some(42),
            record_id: original.record_id.clone(),
            run_hash: original.content_hash.clone(),
            plan_hash: original.verification_plan_hash.clone(),
            allow_ready_adjudication: false,
            completion: Some(completion),
        };
        let dispatched = std::cell::Cell::new(false);
        dispatch_pr_mutation(None, Some((worktree.path(), &guard)), || {
            dispatched.set(true);
            Ok(())
        })
        .expect("unchanged verification snapshot must allow dispatch");
        assert!(dispatched.replace(false));

        let mut replacement = original.clone();
        replacement.record_id = "vrr-substituted".to_string();
        crate::cli::verification_record::save(worktree.path(), &replacement).unwrap();

        let error = dispatch_pr_mutation(None, Some((worktree.path(), &guard)), || {
            dispatched.set(true);
            Ok(())
        })
        .expect_err("substituted verification must block dispatch");
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(!dispatched.get(), "external mutation must not run");

        crate::cli::verification_record::save(worktree.path(), &original).unwrap();
        let mut replacement_plan = crate::cli::verification_record::load_plan(worktree.path())
            .unwrap()
            .unwrap();
        replacement_plan.created_at += time::Duration::seconds(1);
        crate::cli::verification_record::save_plan(worktree.path(), &replacement_plan).unwrap();
        dispatch_pr_mutation(None, Some((worktree.path(), &guard)), || {
            dispatched.set(true);
            Ok(())
        })
        .expect("metadata-only plan registration must preserve dispatch eligibility");
        assert!(dispatched.replace(false));

        replacement_plan.commands = vec!["git --exec-path".to_string()];
        crate::cli::verification_record::save_plan(worktree.path(), &replacement_plan).unwrap();
        let error = dispatch_pr_mutation(None, Some((worktree.path(), &guard)), || {
            dispatched.set(true);
            Ok(())
        })
        .expect_err("substituted verification plan must block dispatch");
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("commands"), "{error}");
        assert!(!dispatched.get(), "plan replacement must not reach GitHub");
    }

    #[test]
    fn pr_create_work_shard_delivery_preserves_verification_for_completion() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _spawn_host = crate::cli::test_support::declare_inherited_spawn_host();
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        // Shard delivery evidence is independent of the host's free disk space.
        gwt_config::Settings::update_global(|settings| {
            settings.verification.disk_budget_bytes = Some(0);
            settings.build_artifact_gc.below_bytes = 0;
            settings.build_artifact_gc.below_percent = 0;
            Ok(())
        })
        .expect("fixture disk admission");
        let fixture = crate::cli::verification_record::tests::WorkEventGitFixture::tracked();
        seed_remote_pr_base(&fixture.repo);
        let session_id = "session-pr-shard-delivery";
        let identity = initialize_pr_generation_authority(&fixture.repo, session_id);
        persist_pr_generation_session(&fixture.repo, session_id, identity);
        enable_autonomous_pr_session(&fixture.repo, session_id);
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let mut named =
            gwt_agent::Session::load(&sessions.join(format!("{session_id}.toml"))).unwrap();
        named.agent_name = Some("ミオ".into());
        named.save(&sessions).unwrap();
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            session_id,
        );
        let git = |args: &[&str]| {
            let output = gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(&fixture.repo)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        let work_id = gwt_core::workspace_projection::canonical_work_id(
            &fixture.repo,
            Some("main"),
            Some(&fixture.repo),
        )
        .unwrap();
        let mut done = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Done,
            &work_id,
            gwt_core::timestamp::UtcTimestamp::now(),
        );
        done.owner = Some(s("Issue #42"));
        done.title = Some(s("PR shard delivery"));
        done.agent_session_id = Some(s(session_id));
        done.execution_container = Some(
            gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
                branch: Some(s("main")),
                worktree_path: Some(fixture.repo.clone()),
                pr_number: None,
                pr_url: None,
                pr_state: None,
            },
        );
        let mut projection =
            gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&fixture.repo);
        projection.id = work_id.clone();
        gwt_core::workspace_projection::save_workspace_projection(&fixture.repo, &projection)
            .unwrap();
        gwt_core::workspace_projection::record_workspace_work_event(&fixture.repo, done).unwrap();
        git(&["add", "--", ".gwt/work/events"]);
        fixture.commit("chore(work): seed canonical Work");
        fixture.push();
        crate::cli::verification_record::save_work_event_settlement_record(
            &fixture.repo,
            session_id,
            false,
        )
        .unwrap();
        let mut env = crate::cli::TestEnv::new(fixture.repo.clone());
        env.client.seed(gwt_github::IssueSnapshot {
            author_login: None,
            number: gwt_github::IssueNumber(42),
            title: "delivery".into(),
            body: String::new(),
            labels: vec![],
            state: gwt_github::IssueState::Open,
            updated_at: gwt_github::UpdatedAt::new("2026-10-15T00:00:00Z"),
            comments: vec![],
        });
        let mut out = String::new();
        for command in [
            crate::cli::verification_record::VerifyCommand::Plan {
                commands: vec![s("git --version")],
                derive: false,
            },
            crate::cli::verification_record::VerifyCommand::Run {
                commands: vec![s("git --version")],
                max_wait_secs: None,
                headed_e2e_commands: Vec::new(),
                user_verification_result: None,
            },
        ] {
            assert_eq!(
                crate::cli::verification_record::run(&mut env, command, &mut out).unwrap(),
                0,
                "{out}"
            );
        }
        let verified = crate::cli::verification_record::load(&fixture.repo)
            .unwrap()
            .unwrap();
        env.seed_created_pr(seeded_pr());
        let mut ruling = gwt_core::coordination::BoardEntry::new(
            gwt_core::coordination::AuthorKind::Agent,
            "codex",
            gwt_core::coordination::BoardEntryKind::Decision,
            "PM default ruling (override available): keep the internal name.",
            None,
            None,
            Vec::new(),
            vec![s("#42")],
        );
        ruling.origin_session_id = Some(s(session_id));
        crate::board_provider::post_entry(&fixture.repo, ruling).unwrap();
        crate::cli::operation_warnings::take();
        assert_eq!(
            run(
                &mut env,
                PrCommand::CreateBody {
                    base: s("develop"),
                    head: None,
                    title: s("PR shard delivery"),
                    body: s("User Verification Result: n/a (autonomous)\nAgent Visual Check: n/a (no UI surface)\n"),
                    labels: vec![],
                    draft: false,
                },
                &mut out
            )
            .unwrap(),
            0,
            "{out}"
        );
        seed_prepared_completion_pr(
            &mut env,
            &fixture.repo,
            verified.verified_head.as_deref().unwrap(),
        );
        assert!(env
            .pr_create_call_log
            .last()
            .unwrap()
            .body
            .lines()
            .any(|line| line.trim() == "— Codex"));
        // pr-management FR-007: the section is there, the words are not.
        let created = &env.pr_create_call_log.last().unwrap().body;
        assert!(
            created
                .contains("## Decided without asking\n\nThe agent recorded 1 decision of its own"),
            "{created}"
        );
        assert!(!created.contains("keep the internal name"), "{created}");
        assert_eq!(
            crate::work_results::own_decisions_said(&fixture.repo, 42).unwrap(),
            Some(Said::Unsaid)
        );
        assert!(crate::cli::operation_warnings::take()
            .iter()
            .any(|warning| warning.code == "own_decisions_not_said"));
        assert!(env
            .client
            .comments(gwt_github::IssueNumber(42))
            .iter()
            .any(|comment| comment.body.contains("が PR #7 を作成")));
        let items = gwt_core::workspace_projection::load_workspace_work_items(&fixture.repo)
            .unwrap()
            .unwrap();
        let pr_event = items
            .work_items
            .iter()
            .find(|item| item.id == work_id)
            .unwrap()
            .events
            .iter()
            .find(|event| event.kind == gwt_core::workspace_projection::WorkEventKind::Pr)
            .expect("pr.create must produce the canonical PR metadata shard");
        assert!(
            gwt_core::paths::gwt_repo_local_work_event_shard_path(&fixture.repo, &pr_event.id)
                .is_file()
        );
        // #4669: delivery must not require another commit for the shard
        // produced by pr.create itself.
        assert!(
            crate::cli::verification_record::save_work_event_settlement_record(
                &fixture.repo,
                session_id,
                true,
            )
            .unwrap()
            .status
            .is_settled(),
            "producer-created PR metadata must not dirty settlement"
        );
        assert_eq!(
            crate::cli::verification_record::evaluate_evidence(&fixture.repo, session_id, Some(42)),
            crate::cli::verification_record::EvidenceStatus::Fresh
        );

        // #5278: the actual PR receipt commit, rather than the old verified
        // SHA, must also be admissible without another verification run.
        git(&["add", "--", ".gwt/work/events"]);
        fixture.commit("chore(work): deliver PR receipt");
        fixture.push();
        let receipt_head = String::from_utf8(
            gwt_core::process::hidden_command("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(&fixture.repo)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_string();
        assert_ne!(
            Some(receipt_head.as_str()),
            verified.verified_head.as_deref()
        );
        env.completion_prs.get_mut(&7).unwrap().head_sha = receipt_head;
        assert!(
            crate::cli::completion_pr::admit(&mut env, session_id, Some(42), None, &mut out)
                .unwrap_err()
                .contains("wait for CI, auto-merge and confirmed merge")
        );
        env.completion_prs.get_mut(&7).unwrap().state = gwt_git::pr_status::PrState::Merged;
        let admission =
            crate::cli::completion_pr::admit(&mut env, session_id, Some(42), None, &mut out);
        assert!(admission.is_ok(), "{admission:?}: {out}");

        // #5216: a review Session may resume this same Work after final Done.
        // Its immutable shard must survive delivery without another commit/PR.
        let mut resume = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Resume,
            &work_id,
            gwt_core::timestamp::UtcTimestamp::now(),
        );
        resume.agent_session_id = Some(s("independent-review-session"));
        gwt_core::workspace_projection::record_workspace_work_event(&fixture.repo, resume.clone())
            .unwrap();
        let resume_path =
            gwt_core::paths::gwt_repo_local_work_event_shard_path(&fixture.repo, &resume.id);
        let resume_bytes = std::fs::read(&resume_path).unwrap();
        let pending = crate::cli::verification_record::save_work_event_settlement_record(
            &fixture.repo,
            session_id,
            true,
        )
        .unwrap();
        assert!(pending.obligation_open && !pending.status.is_settled());

        // A real source change must still refuse completion with this same run.
        std::fs::write(fixture.repo.join("src.txt"), "changed source\n").unwrap();
        assert_eq!(
            crate::cli::verification_record::evaluate_evidence(&fixture.repo, session_id, Some(42)),
            crate::cli::verification_record::EvidenceStatus::StaleFingerprint,
            "uncommitted product changes must remain protected"
        );
        git(&["add", "--", "src.txt"]);
        fixture.commit("fix: change source after verification");
        fixture.push();
        out.clear();
        assert_eq!(
            crate::cli::execution_state::run(
                &mut env,
                crate::cli::execution_state::ExecutionCommand::Complete { pr: None },
                &mut out
            )
            .unwrap(),
            2,
            "{out}"
        );
        assert!(out.contains("stale"), "{out}");
        assert!(
            crate::cli::verification_record::load_work_event_settlement_record(&fixture.repo)
                .unwrap()
                .unwrap()
                .obligation_open,
            "refused delivery must not close the bookkeeping obligation"
        );
        // Restore the fixture's delivery commit, without rerunning verification.
        git(&["reset", "--hard", "HEAD^"]);
        git(&["push", "--force", "origin", "main"]);
        env.completion_prs.get_mut(&7).unwrap().state = gwt_git::pr_status::PrState::Merged;
        out.clear();
        assert_eq!(
            crate::cli::execution_state::run(
                &mut env,
                crate::cli::execution_state::ExecutionCommand::Complete { pr: None },
                &mut out
            )
            .unwrap(),
            0,
            "{out}"
        );
        let completed = crate::cli::execution_state::load(&fixture.repo)
            .unwrap()
            .unwrap();
        assert!(env
            .client
            .comments(gwt_github::IssueNumber(42))
            .iter()
            .any(|comment| comment.body.contains("が対応を完了")));
        let bookkeeping =
            crate::cli::verification_record::load_work_event_settlement_record(&fixture.repo)
                .unwrap()
                .unwrap();
        assert!(
            !bookkeeping.obligation_open,
            "verified merged delivery must close its own bookkeeping obligation"
        );
        assert_eq!(bookkeeping.status, pending.status, "keep the audit warning");
        assert_eq!(std::fs::read(&resume_path).unwrap(), resume_bytes);
        assert_eq!(bookkeeping.execution_binding, pending.execution_binding);
        assert_eq!(
            crate::cli::hook::work_event_settlement_stop_check::handle_with_input(
                &fixture.repo,
                r#"{"stop_hook_active":false}"#,
                Some(session_id),
            ),
            crate::cli::hook::HookOutput::Silent,
            "completed delivery must not be blocked by the untracked producer shard"
        );
        assert_eq!(
            completed
                .completion_evidence
                .unwrap()
                .verification_record_id,
            verified.record_id
        );
        assert_eq!(
            crate::cli::verification_record::load(&fixture.repo)
                .unwrap()
                .unwrap()
                .content_hash,
            verified.content_hash
        );

        // #4758 / #4556: a post-delivery edit without an execution binding
        // uses the existing Work/PR target rather than the generation writer.
        // Its metadata must not create another delivery/verification cycle.
        let mut merged_pr = seeded_pr();
        merged_pr.state = gwt_git::pr_status::PrState::Merged;
        sync_edited_workspace_pr_metadata(&mut env, &merged_pr).unwrap();
        for _ in 0..2 {
            let receipt = crate::cli::verification_record::save_work_event_settlement_record(
                &fixture.repo,
                session_id,
                false,
            )
            .unwrap();
            assert!(
                !receipt.obligation_open,
                "post-delivery PR editing must close in one cycle: {:?}",
                receipt.status
            );
            sync_edited_workspace_pr_metadata(&mut env, &merged_pr).unwrap();
        }
        assert_eq!(
            crate::cli::verification_record::evaluate_evidence(&fixture.repo, session_id, Some(42)),
            crate::cli::verification_record::EvidenceStatus::Fresh
        );
        assert_eq!(
            crate::cli::hook::work_event_settlement_stop_check::handle_with_input(
                &fixture.repo,
                r#"{"stop_hook_active":false}"#,
                Some(session_id),
            ),
            crate::cli::hook::HookOutput::Silent
        );

        // The same kind and metadata are not proof of a delivery operation.
        let mut unproven = pr_event.clone();
        unproven.id = "agent-authored-pr-event".into();
        let unproven_path =
            gwt_core::paths::gwt_repo_local_work_event_shard_path(&fixture.repo, &unproven.id);
        std::fs::create_dir_all(unproven_path.parent().unwrap()).unwrap();
        std::fs::write(
            &unproven_path,
            format!("{}\n", serde_json::to_string(&unproven).unwrap()),
        )
        .unwrap();
        let receipt = crate::cli::verification_record::save_work_event_settlement_record(
            &fixture.repo,
            session_id,
            true,
        )
        .unwrap();
        assert!(!receipt.status.is_settled());
        assert!(matches!(
            crate::cli::hook::work_event_settlement_stop_check::handle_with_input(
                &fixture.repo,
                r#"{"stop_hook_active":false}"#,
                Some(session_id),
            ),
            crate::cli::hook::HookOutput::StopBlock { .. }
        ));
        std::fs::remove_file(unproven_path).unwrap();

        // Even a certified path loses the exemption if its bytes change.
        let path =
            gwt_core::paths::gwt_repo_local_work_event_shard_path(&fixture.repo, &pr_event.id);
        let mut changed = pr_event.clone();
        changed.title = Some("modified by agent".into());
        std::fs::write(
            path,
            format!("{}\n", serde_json::to_string(&changed).unwrap()),
        )
        .unwrap();
        assert!(
            !crate::cli::verification_record::evaluate_work_event_settlement(&fixture.repo)
                .is_settled()
        );
    }

    #[test]
    fn pr_create_accepts_completed_lifecycle_receipt_and_handoff_prompt() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _spawn_host = crate::cli::test_support::declare_inherited_spawn_host();
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        // Lifecycle receipt acceptance is independent of the host's free disk space.
        gwt_config::Settings::update_global(|settings| {
            settings.verification.disk_budget_bytes = Some(0);
            settings.build_artifact_gc.below_bytes = 0;
            settings.build_artifact_gc.below_percent = 0;
            Ok(())
        })
        .expect("fixture disk admission");
        let fixture = crate::cli::verification_record::tests::WorkEventGitFixture::tracked();
        seed_remote_pr_base(&fixture.repo);
        let session_id = "session-completed-settled-handoff";
        let active_identity = initialize_pr_generation_authority(&fixture.repo, session_id);
        persist_pr_generation_session(&fixture.repo, session_id, active_identity.clone());
        seed_pr_generation_work(&fixture.repo, session_id);
        enable_autonomous_pr_session(&fixture.repo, session_id);
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            session_id,
        );

        fixture.append_event("terminal-update-awaiting-delivery");
        let pending_receipt = crate::cli::verification_record::save_work_event_settlement_record(
            &fixture.repo,
            session_id,
            true,
        )
        .expect("record the terminal Work update before delivery");
        assert!(pending_receipt.obligation_open);
        assert!(!pending_receipt.status.is_settled());
        fixture.stage_events();
        fixture.commit("chore(work): record terminal Work event");
        fixture.push();

        let receipt = crate::cli::verification_record::save_work_event_settlement_record(
            &fixture.repo,
            session_id,
            false,
        )
        .expect("persist settled Active-generation Work receipt");
        assert!(receipt.status.is_settled());
        assert!(!receipt.obligation_open);
        assert_eq!(receipt.execution_binding, Some(active_identity.clone()));

        let mut env = crate::cli::TestEnv::new(fixture.repo.clone());
        let mut verify_out = String::new();
        assert_eq!(
            crate::cli::verification_record::run(
                &mut env,
                crate::cli::verification_record::VerifyCommand::Plan {
                    commands: vec!["git --version".to_string()],
                    derive: false,
                },
                &mut verify_out,
            )
            .expect("register canonical verification plan"),
            0,
            "{verify_out}",
        );
        verify_out.clear();
        assert_eq!(
            crate::cli::verification_record::run(
                &mut env,
                crate::cli::verification_record::VerifyCommand::Run {
                    commands: vec!["git --version".to_string()],
                    max_wait_secs: None,
                    headed_e2e_commands: Vec::new(),
                    user_verification_result: None,
                },
                &mut verify_out,
            )
            .expect("run canonical verification"),
            0,
            "{verify_out}",
        );

        // #5034: autonomous completion requires a prepared owner PR. This
        // fixture still exercises Completed receipt/authority and non-Draft
        // creation; it no longer completes before any PR exists.
        let verification = crate::cli::verification_record::load(&fixture.repo)
            .unwrap()
            .unwrap();
        seed_prepared_completion_pr(
            &mut env,
            &fixture.repo,
            verification.verified_head.as_deref().unwrap(),
        );
        env.completion_prs.get_mut(&7).unwrap().state = gwt_git::pr_status::PrState::Merged;
        let mut completion_out = String::new();
        assert_eq!(
            crate::cli::execution_state::run(
                &mut env,
                crate::cli::execution_state::ExecutionCommand::Complete { pr: None },
                &mut completion_out,
            )
            .expect("complete generation through the canonical command"),
            0,
            "{completion_out}",
        );
        let completed_identity = crate::cli::execution_state::current_execution_binding(
            &fixture.repo,
            crate::cli::execution_state::ExecutionOwnerKey {
                kind: crate::cli::execution_state::ExecutionOwnerKind::Issue,
                number: 42,
            },
        )
        .expect("read completed generation binding")
        .expect("completed generation binding");
        assert_eq!(
            active_identity.generation_id,
            completed_identity.generation_id
        );
        assert_eq!(active_identity.binding_id, completed_identity.binding_id);
        assert_ne!(
            active_identity.ledger_head_hash,
            completed_identity.ledger_head_hash
        );
        let diagnosis = crate::cli::execution_state::diagnose(&fixture.repo, Some(session_id));
        assert_eq!(
            diagnosis.work_event_receipt_matches_current_generation,
            Some(true),
            "Completed diagnosis must accept the authentic Active lifecycle prefix",
        );

        crate::cli::action_obligation::mark_from_prompt(&fixture.repo, session_id, "進めて")
            .expect("record Completed handoff prompt");
        let events_path = fixture.repo.join(".gwt/work/events.jsonl");
        let events_before = std::fs::read(&events_path).expect("read Work events before PR");
        env.seed_created_pr(seeded_pr());

        let mut out = String::new();
        assert_eq!(
            run(
                &mut env,
                PrCommand::CreateBody {
                    base: s("develop"),
                    head: None,
                    title: s("completed settled handoff"),
                    body: s("body"),
                    labels: vec![],
                    draft: false,
                },
                &mut out,
            )
            .expect("create Ready PR from settled Completed generation"),
            0,
            "{out}",
        );

        assert_eq!(env.pr_create_call_log.len(), 1);
        assert!(crate::cli::action_obligation::open_kinds(&fixture.repo, session_id).is_empty());
        assert_eq!(
            std::fs::read(&events_path).expect("read Work events after PR"),
            events_before,
            "post-completion handoff must not append a terminal Work event",
        );
        assert_eq!(
            crate::cli::execution_state::current_execution_binding(
                &fixture.repo,
                crate::cli::execution_state::ExecutionOwnerKey {
                    kind: crate::cli::execution_state::ExecutionOwnerKind::Issue,
                    number: 42,
                },
            )
            .expect("read binding after PR")
            .expect("binding after PR"),
            completed_identity,
            "PR handoff must not create or rewrite an execution generation",
        );
    }

    #[test]
    fn pr_mutations_allow_pushed_branch_without_generation_scoped_work_receipt() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _spawn_host = crate::cli::test_support::declare_inherited_spawn_host();
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        // Receipt independence is unrelated to the host's free disk space.
        gwt_config::Settings::update_global(|settings| {
            settings.verification.disk_budget_bytes = Some(0);
            settings.build_artifact_gc.below_bytes = 0;
            settings.build_artifact_gc.below_percent = 0;
            Ok(())
        })
        .expect("fixture disk admission");
        let fixture = crate::cli::verification_record::tests::WorkEventGitFixture::tracked();
        seed_remote_pr_base(&fixture.repo);
        let session_id = "session-receipt-independent-pr";
        let identity = initialize_pr_generation_authority(&fixture.repo, session_id);
        persist_pr_generation_session(&fixture.repo, session_id, identity);
        seed_pr_generation_work(&fixture.repo, session_id);
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            session_id,
        );
        assert!(
            crate::cli::verification_record::load_work_event_settlement_record(&fixture.repo)
                .expect("read absent Work receipt")
                .is_none(),
            "the acceptance fixture must start without a generation-scoped Work receipt",
        );

        let mut env = crate::cli::TestEnv::new(fixture.repo.clone());
        let mut verify_out = String::new();
        assert_eq!(
            crate::cli::verification_record::run(
                &mut env,
                crate::cli::verification_record::VerifyCommand::Plan {
                    commands: vec!["git --version".to_string()],
                    derive: false,
                },
                &mut verify_out,
            )
            .expect("register receipt-independent PR verification plan"),
            0,
            "{verify_out}",
        );
        verify_out.clear();
        assert_eq!(
            crate::cli::verification_record::run(
                &mut env,
                crate::cli::verification_record::VerifyCommand::Run {
                    commands: vec!["git --version".to_string()],
                    max_wait_secs: None,
                    headed_e2e_commands: Vec::new(),
                    user_verification_result: None,
                },
                &mut verify_out,
            )
            .expect("run receipt-independent PR verification"),
            0,
            "{verify_out}",
        );
        assert!(
            crate::cli::verification_record::load_work_event_settlement_record(&fixture.repo)
                .expect("read Work receipt after verification")
                .is_none(),
            "verification must not manufacture the missing receipt used by this acceptance case",
        );
        env.seed_pr(7, seeded_pr());
        seed_readable_pr_body(&mut env);
        env.seed_created_pr(seeded_pr());

        // Comment was already outside `is_pr_mutation`; keep it in this
        // matrix because FR-020 defines receipt independence for the whole
        // create/edit/ready/comment family.
        let commands = [
            PrCommand::CreateBody {
                base: s("develop"),
                head: None,
                title: s("ready without receipt"),
                body: s("body"),
                labels: vec![],
                draft: false,
            },
            PrCommand::EditBody {
                number: 7,
                base: None,
                title: Some(s("updated without receipt")),
                body: Some(s("updated body")),
                add_labels: vec![],
            },
            PrCommand::Ready { number: 7 },
            PrCommand::CommentBody {
                number: 7,
                body: s("receipt state is not PR authority"),
            },
        ];
        for command in commands {
            let mut out = String::new();
            let code = run(&mut env, command, &mut out)
                .expect("dispatch PR operation without a Work receipt");
            assert_eq!(code, 0, "{out}");
        }

        assert_eq!(env.pr_create_call_log.len(), 1);
        assert_eq!(env.pr_edit_call_log.len(), 1);
        assert_eq!(env.pr_ready_call_log, vec![7]);
        assert_eq!(env.pr_comments.len(), 1);
    }

    #[test]
    fn pr_mutation_refuses_capability_rotation_before_external_dispatch() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let worktree = tempfile::tempdir().expect("PR authority repository");
        crate::cli::trusted_store::init_git_repo_with_origin(worktree.path());
        let identity = initialize_pr_generation_authority(worktree.path(), "session-current");
        persist_pr_generation_session(worktree.path(), "session-current", identity);
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "session-current",
        );
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        crate::cli::trusted_store::set_write_lease_acquired_hook(move || {
            gwt_agent::rotate_session_execution_capability(&sessions_dir, "session-current")
                .expect("rotate capability after the PR gate snapshot");
        });
        let mut env = crate::cli::TestEnv::new(worktree.path().to_path_buf());
        env.seed_pr(7, seeded_pr());
        let mut out = String::new();

        let error = run(
            &mut env,
            PrCommand::EditBody {
                number: 7,
                base: None,
                title: Some(s("updated")),
                body: None,
                add_labels: vec![],
            },
            &mut out,
        )
        .expect_err("a rotated capability must refuse dispatch");

        assert!(error
            .to_string()
            .contains("changed before external dispatch"));
        assert!(
            env.pr_edit_call_log.is_empty(),
            "authority loss must be detected before the GitHub mutation",
        );
    }

    #[test]
    fn pr_family_parse_directly_handles_current() {
        let cmd = parse(&[s("current")]).expect("parse pr family command");
        assert_eq!(cmd, PrCommand::Current);
    }

    // SPEC-3248 P8b (T-112/AS-33): Ready handoffs are gated on the current
    // session's execution state and verification evidence. Draft is prohibited.
    #[test]
    fn pr_handoff_gate_blocks_ready_paths_until_evidence_or_settlement() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _legacy = gwt_core::test_support::ScopedEnvOverride::unset(
            crate::autonomous_handoff::GWT_AUTONOMOUS_EXECUTION_ENV,
        );
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "sess-pr",
        );
        let tmp = tempfile::tempdir().expect("tempdir");
        crate::cli::execution_state::materialize_at_launch(
            tmp.path(),
            crate::cli::execution_state::ExecutionOwnerKind::Issue,
            42,
            "sess-pr",
            "launch",
            false,
        )
        .unwrap();

        let mut env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        env.seed_pr(7, seeded_pr());
        seed_readable_pr_body(&mut env);
        env.seed_created_pr(seeded_pr());

        // Active execution without evidence: non-draft create and Ready refuse.
        let mut out = String::new();
        let code = run(
            &mut env,
            PrCommand::CreateBody {
                base: s("develop"),
                head: None,
                title: s("t"),
                body: s("b"),
                labels: vec![],
                draft: false,
            },
            &mut out,
        )
        .expect("run pr create");
        assert_eq!(code, 2, "{out}");
        assert!(out.contains("PR handoff refused"), "{out}");
        assert!(
            env.pr_create_call_log.is_empty(),
            "create must not reach gh"
        );

        let mut out = String::new();
        let code = run(&mut env, PrCommand::Ready { number: 7 }, &mut out).expect("run pr ready");
        assert_eq!(code, 2, "{out}");
        assert!(env.pr_ready_call_log.is_empty(), "ready must not reach gh");

        // Draft creation is prohibited, even while implementation is active.
        let mut out = String::new();
        let code = run(
            &mut env,
            PrCommand::CreateBody {
                base: s("develop"),
                head: None,
                title: s("t"),
                body: s("b"),
                labels: vec![],
                draft: true,
            },
            &mut out,
        )
        .expect("refuse prohibited Draft creation");
        assert_eq!(code, 2, "{out}");
        assert!(out.contains("Draft PRs are prohibited"), "{out}");
        assert!(env.pr_create_call_log.is_empty());

        // Fresh evidence (plan + covering run) unlocks the Ready handoff.
        crate::cli::verification_record::save_plan(
            tmp.path(),
            &crate::cli::verification_record::VerificationPlanRecord::from(
                crate::cli::verification_record::VerificationPlanData {
                    format_version: Some(1),
                    session_id: "sess-pr".to_string(),
                    owner_number: Some(42),
                    execution_binding: None,
                    commands: vec!["git --version".to_string()],
                    derived: false,
                    worktree_fingerprint: String::new(),
                    surfaces: Vec::new(),
                    generated_outputs: Vec::new(),
                    quarantines: Vec::new(),
                    created_at: gwt_core::timestamp::UtcTimestamp::now(),
                    content_hash: String::new(),
                },
            ),
        )
        .unwrap();
        crate::cli::verification_record::run_verification(
            tmp.path(),
            "sess-pr",
            &["git --version".to_string()],
        )
        .unwrap();
        let mut out = String::new();
        let code = run(&mut env, PrCommand::Ready { number: 7 }, &mut out).expect("run pr ready");
        assert_eq!(code, 0, "{out}");
        assert_eq!(env.pr_ready_call_log, vec![7]);

        // A terminally blocked execution refuses entirely, even with evidence.
        crate::cli::execution_state::materialize_at_launch(
            tmp.path(),
            crate::cli::execution_state::ExecutionOwnerKind::Issue,
            42,
            "sess-pr",
            "launch",
            false,
        )
        .unwrap();
        crate::cli::execution_state::settle(
            tmp.path(),
            "sess-pr",
            crate::cli::execution_state::ExecutionSettlement::Blocked {
                reason: "environment blocker".to_string(),
                missing_verification: None,
            },
        )
        .unwrap();
        let mut out = String::new();
        let code = run(&mut env, PrCommand::Ready { number: 7 }, &mut out).expect("run pr ready");
        assert_eq!(code, 2, "{out}");
        assert!(out.contains("terminally blocked"), "{out}");

        // AS-33: a blocked execution refuses ordinary creation and edits.
        let mut out = String::new();
        let code = run(
            &mut env,
            PrCommand::CreateBody {
                base: s("develop"),
                head: None,
                title: s("t"),
                body: s("b"),
                labels: vec![],
                draft: false,
            },
            &mut out,
        )
        .expect("run Ready creation while blocked");
        assert_eq!(code, 2, "{out}");
        let mut out = String::new();
        let code = run(
            &mut env,
            PrCommand::EditBody {
                number: 7,
                base: None,
                title: Some(s("t2")),
                body: None,
                add_labels: vec![],
            },
            &mut out,
        )
        .expect("run pr edit while blocked");
        assert_eq!(code, 2, "{out}");
        assert!(env.pr_edit_call_log.is_empty(), "edit must not reach gh");

        env.stdin = serde_json::json!({
            "schema_version": 1,
            "operation": "pr.edit",
            "params": {"number": 7, "base": "develop"}
        })
        .to_string();
        assert_eq!(crate::cli::dispatch(&mut env, &[s("gwtd")]), 2);
        assert!(
            env.pr_edit_call_log.is_empty(),
            "base edit must not bypass authority"
        );

        // Issue #3693: containment remains available when producing changes
        // are blocked, without requiring a new verification record.
        env.stdin = serde_json::json!({
            "schema_version": 1,
            "operation": "pr.close",
            "params": {"number": 7}
        })
        .to_string();
        assert_eq!(crate::cli::dispatch(&mut env, &[s("gwtd")]), 0);
        assert_eq!(
            env.fetch_pr(7).unwrap().state,
            gwt_git::pr_status::PrState::Closed
        );
        assert!(env.pr_comments.is_empty(), "a closure comment is optional");
    }

    #[test]
    fn pr_ready_accepts_exact_board_decision_without_relaxing_other_gates() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "sess-pr",
        );
        let tmp = tempfile::tempdir().expect("tempdir");
        crate::cli::trusted_store::init_git_repo_with_origin(tmp.path());
        enable_autonomous_pr_session(tmp.path(), "sess-pr");
        crate::cli::execution_state::materialize_at_launch(
            tmp.path(),
            crate::cli::execution_state::ExecutionOwnerKind::Issue,
            42,
            "sess-pr",
            "launch",
            false,
        )
        .unwrap();

        let command = "git definitely-not-a-subcommand".to_string();
        // #5094: commands after a blocking raw FAIL are skipped, so only the
        // final command can fail for a Board decision to be consumable.
        let passing_command = "git --version".to_string();
        crate::cli::verification_record::save_plan(
            tmp.path(),
            &crate::cli::verification_record::VerificationPlanRecord::from(
                crate::cli::verification_record::VerificationPlanData {
                    format_version: Some(1),
                    session_id: "sess-pr".to_string(),
                    owner_number: Some(42),
                    execution_binding: None,
                    commands: vec![passing_command.clone(), command.clone()],
                    derived: false,
                    worktree_fingerprint: String::new(),
                    surfaces: Vec::new(),
                    generated_outputs: Vec::new(),
                    quarantines: Vec::new(),
                    created_at: gwt_core::timestamp::UtcTimestamp::now(),
                    content_hash: String::new(),
                },
            ),
        )
        .unwrap();
        let (record, _) = crate::cli::verification_record::run_verification(
            tmp.path(),
            "sess-pr",
            &[passing_command, command.clone()],
        )
        .unwrap();
        assert!(!record.all_passed);

        let decision = gwt_core::coordination::BoardEntry::new(
            gwt_core::coordination::AuthorKind::Agent,
            "PM",
            gwt_core::coordination::BoardEntryKind::Decision,
            format!(
                "Verification record: {}\nFailing command: {command}\nReason: accepted for PR handoff",
                record.record_id
            ),
            None,
            None,
            Vec::new(),
            Vec::new(),
        );
        let decision_id = decision.id.clone();
        gwt_core::coordination::post_entry(tmp.path(), decision).unwrap();

        let mut env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        env.seed_pr(7, seeded_pr());
        seed_readable_pr_body(&mut env);
        env.pr_quarantine_contexts.get_mut(&7).unwrap().body =
            "User Verification Result: n/a (autonomous)\n".to_string();
        env.seed_created_pr(seeded_pr());

        let mut out = String::new();
        let code = run(&mut env, PrCommand::Ready { number: 7 }, &mut out)
            .expect("run unadjudicated pr ready");
        assert_eq!(code, 2, "{out}");
        assert!(env.pr_ready_call_log.is_empty());
        assert!(env.pr_comments.is_empty());

        let mut verify_out = String::new();
        let code = crate::cli::verification_record::run(
            &mut env,
            crate::cli::verification_record::VerifyCommand::Adjudicate {
                record_id: record.record_id.clone(),
                command: command.clone(),
                board_entry_id: decision_id.clone(),
            },
            &mut verify_out,
        )
        .expect("attach Board decision");
        assert_eq!(code, 0, "{verify_out}");
        assert_eq!(
            crate::cli::verification_record::evaluate_evidence(tmp.path(), "sess-pr", Some(42),),
            crate::cli::verification_record::EvidenceStatus::Failing,
            "non-PR evidence consumers must retain the raw failure",
        );

        let mut out = String::new();
        let code = run(
            &mut env,
            PrCommand::CreateBody {
                base: s("develop"),
                head: None,
                title: s("non-draft create"),
                body: s("body"),
                labels: vec![],
                draft: false,
            },
            &mut out,
        )
        .expect("run non-draft create");
        assert_eq!(code, 2, "{out}");
        assert!(env.pr_create_call_log.is_empty());

        let mut out = String::new();
        let code = run(&mut env, PrCommand::Ready { number: 7 }, &mut out)
            .expect("run adjudicated pr ready");
        assert_eq!(code, 0, "{out}");
        assert_eq!(env.pr_ready_call_log, vec![7]);
        // Issue #7697 AC-5: this operation leaves auto-merge to the merge
        // automation, which arms a reviewed PR only after its PASS verdict.
        assert!(env.pr_auto_merge_call_log.is_empty());
        assert_eq!(env.pr_comments.len(), 1);
        assert_eq!(env.pr_comments[0].0, 7);
        assert!(env.pr_comments[0].1.contains(&decision_id));
        assert!(env.pr_comments[0].1.contains(&command));

        let worktree = tmp.path().to_path_buf();
        let mut replacement = crate::cli::verification_record::load(&worktree)
            .unwrap()
            .unwrap();
        replacement.record_id = "vrr-replaced-after-adjudication".to_string();
        crate::cli::trusted_store::set_write_lease_acquired_hook(move || {
            crate::cli::verification_record::save(&worktree, &replacement).unwrap();
        });
        let error = run(&mut env, PrCommand::Ready { number: 7 }, &mut String::new())
            .expect_err("adjudicated Ready must reject a replacement verification record");
        assert!(
            error
                .to_string()
                .contains("changed before external dispatch"),
            "{error}"
        );
        assert_eq!(env.pr_ready_call_log, vec![7]);
    }

    #[test]
    fn pr_family_run_directly_renders_current_pr() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        env.seed_current_pr(Some(seeded_pr()));

        let mut out = String::new();
        let code = run(&mut env, PrCommand::Current, &mut out).expect("run pr family");

        assert_eq!(code, 0);
        assert!(out.contains("#7 [OPEN] CLI family split"));
        assert_eq!(env.pr_current_call_count, 1);
        assert!(env.client.call_log().is_empty());
    }

    /// Issue #4074 AC-4: the branches whose commits never reached a PR are part
    /// of the same read the PM already makes, so a ten-day residue like #3551
    /// cannot hide behind "no open PR mentions it".
    #[test]
    fn pr_family_run_reports_unlanded_branches_beside_the_pr_rows() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        env.seed_pr_inventory(vec![seeded_inventory_item()]);
        env.pr_unlanded_branches = vec![
            gwt_git::UnlandedBranch {
                branch: "work/issue-3551".to_string(),
                owner_issue: Some(3551),
                ahead: 3,
                last_commit_at: Some("2026-08-27T04:00:00Z".parse().expect("commit date")),
                has_open_pr: false,
                has_non_gwt_changes: Some(true),
            },
            gwt_git::UnlandedBranch {
                branch: "pm/resident".to_string(),
                owner_issue: None,
                ahead: 2,
                last_commit_at: Some("2026-08-28T04:00:00Z".parse().expect("commit date")),
                has_open_pr: false,
                has_non_gwt_changes: Some(false),
            },
            gwt_git::UnlandedBranch {
                branch: "work/issue-3553".to_string(),
                owner_issue: Some(3553),
                ahead: 1,
                last_commit_at: Some("2026-08-29T04:00:00Z".parse().expect("commit date")),
                has_open_pr: false,
                has_non_gwt_changes: None,
            },
        ];

        let mut out = String::new();
        let code = run(
            &mut env,
            PrCommand::List {
                stale_after_hours: None,
                escalate_after_cycles: None,
                refresh: false,
                include: None,
                force_reason: None,
            },
            &mut out,
        )
        .expect("run pr list");

        assert_eq!(code, 0);
        for field in [
            "\"unlanded_branch_count\": 2",
            "\"branch\": \"work/issue-3551\"",
            "\"owner_issue\": 3551",
            "\"ahead\": 3",
            "\"last_commit_at\": \"2026-08-27T04:00:00Z\"",
            "\"has_open_pr\": false",
            "\"has_non_gwt_changes\": true",
            "\"bookkeeping_only_branch_count\": 1",
            "\"branch\": \"pm/resident\"",
        ] {
            assert!(out.contains(field), "missing {field}: {out}");
        }
        let payload: serde_json::Value = serde_json::from_str(&out).expect("inventory JSON");
        assert_eq!(payload["unlanded_branch_count"], 2);
        assert_eq!(payload["unlanded_branches"][0]["branch"], "work/issue-3551");
        assert_eq!(payload["unlanded_branches"][1]["branch"], "work/issue-3553");
        assert_eq!(
            payload["unlanded_branches"][1]["has_non_gwt_changes"],
            serde_json::Value::Null
        );
        assert_eq!(payload["bookkeeping_only_branch_count"], 1);
        assert_eq!(
            payload["bookkeeping_only_branches"][0],
            serde_json::json!({
                "branch": "pm/resident",
                "owner_issue": null,
                "ahead": 2,
                "last_commit_at": "2026-08-28T04:00:00Z",
                "has_open_pr": false,
                "has_non_gwt_changes": false,
            })
        );
    }

    /// Issue #5390 slice A: exercise the envelope and production tracked reader,
    /// failing only the selected Git command while forwarding all other reads.
    #[test]
    fn pr_list_tracked_local_failures_are_errors_and_recover() {
        let _env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        with_fake_gh_capture("success", |repo, gh_calls| {
            use std::fs;

            let home = tempfile::tempdir().unwrap();
            let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
            let _author = gwt_core::test_support::ScopedEnvOverride::set(
                "GIT_AUTHOR_DATE",
                "2026-10-27T00:00:00Z",
            );
            let _committer = gwt_core::test_support::ScopedEnvOverride::set(
                "GIT_COMMITTER_DATE",
                "2026-10-27T00:00:00Z",
            );
            seed_non_ui_pr_repo(repo);
            fs::write(repo.join("source.txt"), "unlanded source\n").unwrap();
            for args in [
                vec!["add", "source.txt"],
                vec!["commit", "-qm", "source"],
                vec!["update-ref", "refs/remotes/origin/work/issue-5390", "HEAD"],
            ] {
                assert!(gwt_core::process::hidden_command("git")
                    .args(args)
                    .current_dir(repo)
                    .status()
                    .unwrap()
                    .success());
            }
            let bin = home.path().join("bin");
            fs::create_dir(&bin).unwrap();
            let real_git_path = which::which("git").unwrap();
            let real_git = serde_json::to_string(&real_git_path).unwrap();
            let revisions = gwt_core::process::hidden_command(&real_git_path)
                .args(["rev-parse", "HEAD", "HEAD~1", "HEAD^{tree}"])
                .current_dir(repo)
                .output()
                .unwrap();
            assert!(revisions.status.success());
            let revisions = String::from_utf8(revisions.stdout).unwrap();
            let shim = r#"
use std::{env, fs, io::Write, process::{Command, ExitCode}};
fn main() -> ExitCode {
    let bin = env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let args: Vec<_> = env::args().skip(1).collect();
    writeln!(fs::OpenOptions::new().create(true).append(true).open(bin.join("calls")).unwrap(), "{args:?}").unwrap();
    let fail = fs::read_to_string(bin.join("fail")).unwrap_or_default();
    if !fail.is_empty() && args.contains(&fail) {
        eprintln!("injected local inventory {fail} failure");
        return ExitCode::from(1);
    }
    if matches!(fail.as_str(), "no-stdin" | "no-stdin-localized") && args.iter().any(|a| a == "merge-tree") && args.iter().any(|a| a == "--stdin") {
        if fail == "no-stdin-localized" {
            eprintln!("Fehler: unbekannte Option `stdin'");
        } else {
            eprintln!("error: unknown option `stdin'");
        }
        return ExitCode::from(129);
    }
    let mut command = Command::new(REAL_GIT);
    #[cfg(windows)] {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    ExitCode::from(command.args(args).status().unwrap().code().unwrap_or(1) as u8)
}
"#.replace("REAL_GIT", &real_git);
            let source = bin.join("shim.rs");
            fs::write(&source, &shim).unwrap();
            assert!(gwt_core::process::hidden_command("rustc")
                .arg(&source)
                .arg("-o")
                .arg(bin.join(format!("git{}", std::env::consts::EXE_SUFFIX)))
                .current_dir(&bin)
                .status()
                .unwrap()
                .success());
            let path = std::env::join_paths(std::iter::once(bin.clone()).chain(
                std::env::split_paths(&gwt_core::env::var_os("PATH").unwrap()),
            ))
            .unwrap();
            let _path = gwt_core::test_support::ScopedEnvOverride::set("PATH", path);
            let cache_path = gwt_core::paths::gwt_project_dir_for_repo_path(repo)
                .join(gwt_git::PR_INVENTORY_CACHE_FILE);
            let cache = gwt_git::pr_status::PrInventoryCache {
                fetched_at: Some(gwt_core::timestamp::UtcTimestamp::now()),
                ..Default::default()
            };
            cache.save(&cache_path).unwrap();
            let mut env = crate::cli::DefaultCliEnv::new("fixture", "repo", repo.into());
            let mut observe = |stage: &str, params: serde_json::Value| {
                fs::write(bin.join("fail"), stage).unwrap();
                fs::write(bin.join("calls"), "").unwrap();
                let git_start = gwt_core::process::thread_git_duration_ms();
                let started = std::time::Instant::now();
                let mut captured = Vec::new();
                let code = crate::cli::json_envelope::dispatch_input(
                    &mut env,
                    "gwtd",
                    &serde_json::json!({"schema_version":1,"operation":"pr.list","params":params})
                        .to_string(),
                    Some(&mut captured),
                );
                let response: serde_json::Value = serde_json::from_slice(&captured).unwrap();
                let calls = fs::read_to_string(bin.join("calls")).unwrap();
                let evidence = serde_json::json!({
                    "stage": stage, "params": params, "exit_code": code,
                    "fixture_revisions": revisions,
                    "total_ms": started.elapsed().as_secs_f64() * 1000.0,
                    "logged_git_ms": gwt_core::process::thread_git_duration_ms() - git_start,
                    "git_calls": calls.lines().count(), "git_argv": calls,
                    "gh_calls_cumulative": fs::read_to_string(gh_calls).unwrap_or_default().lines().count(),
                    "response": response,
                });
                println!("PR_LIST_A_EVIDENCE {evidence}");
                (code, response)
            };
            // Observe both regressions before asserting, so RED preserves both.
            let enumeration = observe("for-each-ref", serde_json::json!({}));
            let divergence = observe("rev-list", serde_json::json!({"include":[]}));
            let (code, recovered) = observe("", serde_json::json!({}));
            assert_eq!(code, 0, "{recovered}");
            let recovered: serde_json::Value =
                serde_json::from_str(recovered["output"].as_str().unwrap()).unwrap();
            assert_eq!(recovered["source"], "cache");
            assert_eq!(recovered["unlanded_branches"][0]["owner_issue"], 5390);
            assert_eq!(recovered["unlanded_branch_count"], 1);
            let single_candidate_calls = fs::read_to_string(bin.join("calls"))
                .unwrap()
                .lines()
                .count();
            let (code, unknown) = observe("merge-tree", serde_json::json!({"include":[]}));
            assert_eq!(code, 0, "{unknown}");
            let unknown: serde_json::Value =
                serde_json::from_str(unknown["output"].as_str().unwrap()).unwrap();
            assert_eq!(unknown["unlanded_branch_count"], 1);
            assert!(unknown["unlanded_branches"][0]["has_non_gwt_changes"].is_null());
            for stage in ["no-stdin", "no-stdin-localized"] {
                let (code, compatible) = observe(stage, serde_json::json!({"include":[]}));
                assert_eq!(code, 0, "{compatible}");
                let compatible: serde_json::Value =
                    serde_json::from_str(compatible["output"].as_str().unwrap()).unwrap();
                assert_eq!(
                    compatible["unlanded_branches"][0]["has_non_gwt_changes"], true,
                    "{stage}"
                );
            }
            // Only a complete successful enumeration may render an empty stocktake.
            fs::remove_file(repo.join(".git/refs/remotes/origin/work/issue-5390")).unwrap();
            let (code, empty) = observe("", serde_json::json!({"include":[]}));
            assert_eq!(code, 0, "{empty}");
            let empty: serde_json::Value =
                serde_json::from_str(empty["output"].as_str().unwrap()).unwrap();
            assert_eq!(empty["unlanded_branch_count"], 0);
            assert_eq!(empty["unlanded_branches"], serde_json::json!([]));
            // A cold PR cache uses fake gh, then the same tracked entry reuses it.
            fs::remove_file(&cache_path).unwrap();
            let (code, cold) = observe("", serde_json::json!({"include":[]}));
            assert_eq!(code, 0, "{cold}");
            let cold: serde_json::Value =
                serde_json::from_str(cold["output"].as_str().unwrap()).unwrap();
            assert_eq!(cold["source"], "github");
            let (code, warm) = observe("", serde_json::json!({"include":[]}));
            assert_eq!(code, 0, "{warm}");
            let warm: serde_json::Value =
                serde_json::from_str(warm["output"].as_str().unwrap()).unwrap();
            assert_eq!(warm["source"], "cache");
            for (stage, (code, response)) in
                [("for-each-ref", enumeration), ("rev-list", divergence)]
            {
                assert_ne!(
                    code, 0,
                    "{stage} must not become an empty success: {response}"
                );
                assert_eq!(response["ok"], false);
                assert!(
                    response["error"]
                        .as_str()
                        .unwrap()
                        .contains(&format!("injected local inventory {stage} failure")),
                    "{response}"
                );
            }
            // Issue #5390 B: count processes, not wall time. Repeating local
            // history and merge walks for every candidate caused native stalls.
            for number in 1..=8 {
                assert!(gwt_core::process::hidden_command(&real_git_path)
                    .args([
                        "update-ref",
                        &format!("refs/remotes/origin/work/issue-{number}"),
                        "HEAD"
                    ])
                    .current_dir(repo)
                    .status()
                    .unwrap()
                    .success());
            }
            let (code, batched) = observe("", serde_json::json!({"include":[]}));
            assert_eq!(code, 0, "{batched}");
            let batched: serde_json::Value =
                serde_json::from_str(batched["output"].as_str().unwrap()).unwrap();
            assert_eq!(batched["unlanded_branch_count"], 8);
            assert!(batched["unlanded_branches"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["ahead"] == 1 && row["has_non_gwt_changes"] == true));
            let calls = fs::read_to_string(bin.join("calls")).unwrap();
            assert!(
                calls.lines().count() <= single_candidate_calls + 1,
                "batch local inventory reads: {calls}"
            );
        });
    }

    #[test]
    fn pr_list_stale_stocktake_is_unknown_rather_than_empty() {
        let mut read = gwt_git::PrInventoryRead {
            items: vec![seeded_inventory_item()],
            source: "stale-cache",
            fetched_at: None,
            cache_age_secs: Some(3600),
            throttled: Some("budget_reserve".to_string()),
            github_calls: 0,
            hydrated: 0,
            skipped_unchanged: 0,
            unlanded_branches: Vec::new(),
        };
        for (source, expected) in [
            ("stale-cache", serde_json::Value::Null),
            ("github", serde_json::json!([])),
        ] {
            read.source = source;
            let mut out = String::new();
            render_pr_inventory(&mut out, &read);
            let payload: serde_json::Value = serde_json::from_str(&out).unwrap();
            assert_eq!(payload["unlanded_branches"], expected);
            assert_eq!(payload["bookkeeping_only_branches"], expected);
            let count = if expected.is_null() {
                expected
            } else {
                serde_json::json!(0)
            };
            assert_eq!(payload["unlanded_branch_count"], count);
            assert_eq!(payload["bookkeeping_only_branch_count"], count);
        }
    }

    /// SPEC #3835 AC-2 / AC-3 / AC-4 / AC-6: the facts the PM used to collect
    /// by hand reach the row it already reads.
    #[test]
    fn pr_list_renders_the_measured_facts_the_pm_used_to_collect_by_hand() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        let mut item = seeded_inventory_item();
        item.base_ref_name = "develop".to_string();
        item.owner_issue_source = Some("head_branch".to_string());
        item.check_counts = Some(gwt_git::PrCheckCounts {
            success: 16,
            failure: 0,
            skipped: 2,
            in_progress: 0,
            total: 18,
        });
        item.conflict = Some(gwt_git::PrConflictReport {
            conflicting_files: vec!["crates/gwt/src/cli/pr/mod.rs".to_string()],
            conflicting_file_count: 13,
            files_truncated: false,
            behind_by: Some(265),
            probe: None,
        });
        item.unresolved_review_threads = Some(0);
        item.coderabbit_review_complete = Some(true);
        item.ready_to_promote_blocker = Some("behind_base".to_string());
        env.seed_pr_inventory(vec![item]);

        let mut out = String::new();
        let code = run(
            &mut env,
            PrCommand::List {
                stale_after_hours: None,
                escalate_after_cycles: None,
                refresh: false,
                include: None,
                force_reason: None,
            },
            &mut out,
        )
        .expect("run pr list");
        assert_eq!(code, 0);

        let payload: serde_json::Value = serde_json::from_str(&out).expect("pr.list JSON");
        let row = &payload["pull_requests"][0];
        assert_eq!(row["base_ref_name"], "develop");
        assert_eq!(row["owner_issue_source"], "head_branch");
        assert_eq!(row["check_counts"]["skipped"], 2);
        assert_eq!(row["check_counts"]["in_progress"], 0);
        assert_eq!(row["conflict"]["conflicting_file_count"], 13);
        assert_eq!(row["conflict"]["behind_by"], 265);
        assert_eq!(row["unresolved_review_threads"], 0);
        assert_eq!(row["coderabbit_review_complete"], true);
        assert_eq!(row["ready_to_promote_blocker"], "behind_base");
    }

    /// SPEC pm-self-completion-operations FR-017: only a PR whose passed review
    /// is of this head, and that nothing else merges, names the operation.
    #[test]
    fn a_reviewed_pull_request_that_nobody_merges_names_the_merge() {
        let item = |change: fn(&mut gwt_git::PrInventoryItem)| {
            let mut item = seeded_inventory_item();
            item.number = 7;
            item.lifecycle = "MERGE-CANDIDATE".into();
            item.default_action = "propose merge".into();
            item.default_action_operation = None;
            item.is_draft = false;
            item.auto_merge_enabled = false;
            item.is_cross_repository = Some(false);
            item.blocker = None;
            item.head_sha = Some("abc".into());
            change(&mut item);
            item
        };
        let record: crate::AutonomousIssueRecord = serde_json::from_value(serde_json::json!({
            "issue_number": 2, "phase": "delivering", "pr_number": 7, "reviewed_sha": "abc"
        }))
        .unwrap();
        let mut items = [
            item(|_| {}),
            item(|item| item.head_sha = Some("newer".into())),
            item(|item| item.auto_merge_enabled = true),
            item(|item| item.is_draft = true),
            item(|item| item.is_cross_repository = Some(true)),
            item(|item| item.lifecycle = "CI-RED".into()),
        ];
        let named_by = |items: &mut [gwt_git::PrInventoryItem], record| {
            let prefs = crate::SchedulerPrefs {
                autonomous_records: vec![record],
                ..Default::default()
            };
            super::name_reviewed_merges(items, &prefs);
        };
        named_by(&mut items, record.clone());
        let named: Vec<_> = items
            .iter()
            .map(|item| item.default_action_operation.as_deref())
            .collect();
        assert_eq!(
            named,
            [Some("pr.auto_merge.enable"), None, None, None, None, None]
        );
        assert!(items[0].default_action.starts_with("merge:"));

        let reviewing = crate::AutonomousIssueRecord {
            phase: crate::AutonomousPhase::Reviewing,
            ..record
        };
        let mut items = [item(|_| {})];
        named_by(&mut items, reviewing);
        assert_eq!(items[0].default_action, "propose merge");
    }

    /// FR-017: Issues asks a person when nobody merged the passed PR in time.
    /// The PM may still merge it at the reviewed head, and only it: not what a
    /// person stopped, nor what waits for them for another reason.
    #[test]
    fn a_passed_pull_request_handed_to_a_person_still_names_the_merge() {
        const NOW: &str = "2026-07-02T00:10:00Z";
        let handed_over = |end: &dyn Fn(&mut crate::SchedulerState)| {
            let mut state = crate::SchedulerState::new(crate::SchedulerConfig::default());
            state.set_autonomous_mode(true);
            state.set_enabled(true);
            state.complete_active_launch_at(2, "tab::agent-2", NOW);
            state.set_autonomous_phase(2, crate::AutonomousPhase::Implementing);
            state.begin_review(2, 7, "abc");
            state.record_review_verdict(2, true);
            state.begin_delivering(2);
            end(&mut state);
            assert_eq!(
                state.autonomous_record(2).unwrap().phase,
                crate::AutonomousPhase::NeedsHuman
            );
            state.prefs()
        };
        let named = |prefs: &crate::SchedulerPrefs, head: &str| {
            let mut item = seeded_inventory_item();
            item.number = 7;
            item.lifecycle = "MERGE-CANDIDATE".into();
            item.default_action_operation = None;
            item.is_draft = false;
            item.auto_merge_enabled = false;
            item.is_cross_repository = Some(false);
            item.blocker = None;
            item.head_sha = Some(head.into());
            let mut items = [item];
            super::name_reviewed_merges(&mut items, prefs);
            let [item] = items;
            item.default_action_operation.is_some()
        };
        let nobody_merges = |state: &mut crate::SchedulerState| {
            state.exit_delivering(2, 7, crate::DeliveringExit::NobodyMerges, NOW)
        };

        let stopped = |state: &mut crate::SchedulerState| {
            let kind = crate::NeedsHumanKind::UserChoiceRequired;
            state.escalate_to_needs_human(2, kind, "stopped: by the person")
        };

        let mut prefs = handed_over(&nobody_merges);
        assert!(named(&prefs, "abc"));
        assert!(!named(&prefs, "newer"), "a commit after the review");
        prefs.autonomous_mode = false;
        assert!(!named(&prefs, "abc"), "unattended work is off");

        for other in [
            handed_over(&|state| {
                state.exit_delivering(2, 7, crate::DeliveringExit::ClosedUnmerged, NOW)
            }),
            handed_over(&stopped),
            handed_over(&|state| {
                nobody_merges(state);
                stopped(state);
            }),
        ] {
            assert!(!named(&other, "abc"), "{:?}", other.failed_issues);
        }
    }

    /// An unmeasured fact is absent, never rendered as a zero.
    #[test]
    fn pr_list_omits_facts_the_read_did_not_measure() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        env.seed_pr_inventory(vec![seeded_inventory_item()]);

        let mut out = String::new();
        run(
            &mut env,
            PrCommand::List {
                stale_after_hours: None,
                escalate_after_cycles: None,
                refresh: false,
                include: None,
                force_reason: None,
            },
            &mut out,
        )
        .expect("run pr list");

        let payload: serde_json::Value = serde_json::from_str(&out).expect("pr.list JSON");
        let row = &payload["pull_requests"][0];
        for absent in [
            "check_counts",
            "conflict",
            "unresolved_review_threads",
            "coderabbit_review_complete",
        ] {
            assert!(row.get(absent).is_none(), "{absent} must be absent: {out}");
        }
    }

    /// SPEC #3835 AC-1 / AC-3: `pr.view` answers the head branch and the
    /// individual check states, not only the summary.
    #[test]
    fn pr_view_renders_the_head_branch_and_the_check_counts() {
        let mut pr = seeded_pr();
        pr.head_ref_name = "work/issue-3712".to_string();
        pr.check_counts = Some(gwt_git::PrCheckCounts {
            success: 16,
            failure: 0,
            skipped: 2,
            in_progress: 0,
            total: 18,
        });
        let mut out = String::new();
        render_pr(&mut out, &pr);
        assert!(out.starts_with("PR #7 [OPEN]"), "{out}");
        assert!(out.contains("head_ref_name: work/issue-3712"), "{out}");
        assert!(
            out.contains("checks: 16 success / 0 failure / 2 skipped / 0 in_progress (of 18)"),
            "{out}"
        );

        let mut bare = String::new();
        render_pr(&mut bare, &seeded_pr());
        assert!(!bare.contains("checks:"), "{bare}");
    }

    #[test]
    fn pr_list_renders_deferred_user_verification_for_owner_review() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        let mut item = seeded_inventory_item();
        item.is_draft = true;
        item.deferred_user_verification = Some(true);
        env.seed_pr_inventory(vec![item]);

        let mut out = String::new();
        let code = run(
            &mut env,
            PrCommand::List {
                stale_after_hours: None,
                escalate_after_cycles: None,
                refresh: false,
                include: Some(gwt_git::PrInventoryInclude {
                    body: true,
                    ..gwt_git::PrInventoryInclude::default()
                }),
                force_reason: None,
            },
            &mut out,
        )
        .expect("list deferred PRs");

        assert_eq!(code, 0, "{out}");
        let payload: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            payload["pull_requests"][0]["deferred_user_verification"],
            true
        );
    }

    #[test]
    fn pr_family_run_renders_open_pr_inventory_json() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        env.seed_pr_inventory(vec![seeded_inventory_item()]);

        let mut out = String::new();
        let code = run(
            &mut env,
            PrCommand::List {
                stale_after_hours: None,
                escalate_after_cycles: None,
                refresh: false,
                include: None,
                force_reason: None,
            },
            &mut out,
        )
        .expect("run pr list");

        assert_eq!(code, 0);
        assert_eq!(env.pr_list_call_count, 1);
        let payload: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(payload["pull_requests"][0]["kind"], "pull_request");
        assert_eq!(
            payload["pull_requests"][0]["owner_issue_source"],
            "head_branch"
        );
        assert!(out.contains("\"lifecycle\": \"MERGE-CANDIDATE\""), "{out}");
        assert!(
            out.contains("\"default_action\": \"propose merge\""),
            "{out}"
        );
        assert!(out.contains("\"count\": 1"), "{out}");
        assert!(!out.contains("CLI family split body"), "{out}");
        assert!(!out.contains("deferred_user_verification"), "{out}");
        assert!(!out.contains("merge_queue"), "{out}");
        assert!(!out.contains("required_status_checks_strict"), "{out}");
        // Issue #3891 AC-1 / AC-4: where the rows came from and what the read
        // cost are part of every answer, so a throttled or cached read is
        // observable by the PM.
        for field in [
            "\"source\": \"github\"",
            "\"cache_age_secs\": 0",
            "\"throttled\": null",
            "\"github_calls\": 1",
            "\"hydrated\": 0",
            "\"skipped_unchanged\": 1",
        ] {
            assert!(out.contains(field), "missing {field}: {out}");
        }
        // Issue #3868: dwell time, executability, and no-progress counting are
        // part of every row, and the thresholds the PM passed reach the env.
        for field in [
            "\"dwell_hours\": 5",
            "\"stale_after_hours\": 72",
            "\"lifecycle_source\": \"observed\"",
            "\"default_action_executable\": false",
            "\"blocker\": \"owner_issue_closed\"",
            "\"fallback\": \"PM triages",
            "\"unchanged_cycles\": 2",
            "\"escalate_after_cycles\": 3",
            "\"escalation_due\": false",
            "\"head_ref_name\": \"work/issue-7\"",
            "\"owner_issue\": 7",
        ] {
            assert!(out.contains(field), "missing {field}: {out}");
        }
        assert_eq!(
            env.pr_list_options,
            Some(gwt_git::PrInventoryOptions::default())
        );
    }

    /// Issue #4872 AC-4: a probed row carries the merge queue's view, so the
    /// PM can tell a `BEHIND` the queue resolves from one that needs a redo.
    #[test]
    fn pr_list_renders_the_merge_queue_state_of_a_probed_row() {
        let mut item = seeded_inventory_item();
        item.required_status_checks_strict = Some(false);
        item.merge_queue = Some(gwt_git::PrMergeQueueState {
            enabled: true,
            position: Some(2),
            state: Some("AWAITING_CHECKS".to_string()),
        });
        let read = gwt_git::PrInventoryRead {
            items: vec![item],
            source: "github",
            fetched_at: None,
            cache_age_secs: Some(0),
            throttled: None,
            github_calls: 2,
            hydrated: 0,
            skipped_unchanged: 0,
            unlanded_branches: Vec::new(),
        };
        let mut out = String::new();
        render_pr_inventory(&mut out, &read);
        let payload: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            payload["pull_requests"][0]["merge_queue"],
            serde_json::json!({"enabled": true, "position": 2, "state": "AWAITING_CHECKS"})
        );
        assert_eq!(
            payload["pull_requests"][0]["required_status_checks_strict"],
            false
        );
    }

    #[test]
    fn pr_view_renders_the_head_branch() {
        let mut value = serde_json::to_value(seeded_pr()).unwrap();
        value["head_ref_name"] = serde_json::json!("work/issue-3835");
        let pr = serde_json::from_value(value).unwrap();
        let mut out = String::new();
        render_pr(&mut out, &pr);
        assert!(out.contains("head_ref_name: work/issue-3835\n"), "{out}");
    }

    #[test]
    fn pr_list_parses_optional_thresholds() {
        let args: Vec<String> = [
            "list",
            "--stale-after-hours",
            "24",
            "--escalate-after-cycles",
            "2",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(
            parse(&args).expect("parse list"),
            PrCommand::List {
                stale_after_hours: Some(24),
                escalate_after_cycles: Some(2),
                refresh: false,
                include: None,
                force_reason: None,
            }
        );
        let bare: Vec<String> = vec!["list".to_string()];
        assert_eq!(
            parse(&bare).expect("parse bare list"),
            PrCommand::List {
                stale_after_hours: None,
                escalate_after_cycles: None,
                refresh: false,
                include: None,
                force_reason: None,
            }
        );
        let budgeted: Vec<String> = ["list", "--refresh", "--include", "checks,body"]
            .into_iter()
            .map(str::to_string)
            .collect();
        assert_eq!(
            parse(&budgeted).expect("parse budgeted list"),
            PrCommand::List {
                stale_after_hours: None,
                escalate_after_cycles: None,
                refresh: true,
                include: Some(gwt_git::PrInventoryInclude {
                    checks: true,
                    body: true
                }),
                force_reason: None,
            }
        );
    }

    #[test]
    fn pr_list_forwards_thresholds_to_the_env() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        env.seed_pr_inventory(vec![]);
        let mut out = String::new();
        let code = run(
            &mut env,
            PrCommand::List {
                stale_after_hours: Some(24),
                escalate_after_cycles: Some(2),
                refresh: false,
                include: None,
                force_reason: None,
            },
            &mut out,
        )
        .expect("run pr list");
        assert_eq!(code, 0);
        assert_eq!(
            env.pr_list_options,
            Some(gwt_git::PrInventoryOptions {
                stale_after_hours: 24,
                escalate_after_cycles: 2,
                ..gwt_git::PrInventoryOptions::default()
            })
        );
    }

    #[test]
    fn pr_edit_body_retains_the_original_named_producer() {
        let repo = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo.path());
        let mut producer =
            gwt_agent::Session::new(repo.path(), "work/issue-42", gwt_agent::AgentId::Codex);
        producer.id = "producer".into();
        let mut env = crate::cli::TestEnv::new(repo.path().to_path_buf());
        seed_readable_pr_body(&mut env);
        env.pr_quarantine_contexts.get_mut(&7).unwrap().body =
            crate::session_launch::with_named_pr_author("Original description", Some(&producer)).unwrap();
        let body = pr_mutation_body(
            &mut env,
            &PrCommand::EditBody {
                number: 7,
                base: None,
                title: None,
                body: Some("Rewritten description".into()),
                add_labels: vec![],
            },
        )
        .unwrap()
        .unwrap();
        assert!(body.starts_with("Rewritten description"));
        assert!(!body.contains("producer"));
        assert!(body.contains("— Codex"), "{body}");
        assert!(body.contains("\"phase\":\"pr_author\""), "{body}");
        assert_eq!(
            body.lines()
                .filter(|line| line.trim() == "— Codex")
                .count(),
            1,
            "{body}"
        );
    }

    #[test]
    fn pr_edit_refuses_a_malformed_private_writer_marker() {
        let repo = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo.path());
        let mut env = crate::cli::TestEnv::new(repo.path().to_path_buf());
        seed_readable_pr_body(&mut env);
        let body = "Rewritten\n\n<!-- gwt-agent-work {\"session_id\":\"8f7e6d5c-fixture\",} -->";
        assert!(pr_mutation_body(
            &mut env,
            &PrCommand::EditBody {
                number: 7,
                base: None,
                title: None,
                body: Some(body.into()),
                add_labels: vec![],
            },
        ).is_err());
    }

    #[test]
    fn pr_edit_and_comment_stamp_a_different_editor_once() {
        let repo = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo.path());
        let mut producer =
            gwt_agent::Session::new(repo.path(), "work/issue-42", gwt_agent::AgentId::Codex);
        producer.id = "producer".into();
        let mut env = crate::cli::TestEnv::new(repo.path().to_path_buf());
        seed_readable_pr_body(&mut env);
        env.pr_quarantine_contexts.get_mut(&7).unwrap().body =
            crate::session_launch::stamp_github_body(
                "Original description",
                Some(&crate::session_launch::github_writer_for_session(repo.path(), &producer)),
            ).unwrap();
        env.github_writer = Some(crate::session_launch::GithubWriter {
            name: String::new(),
            detail: "Grok Build".to_string(),
            role: crate::session_launch::GithubWriterRole::Agent,
            session_id: "editor".to_string(),
            phase: "write".to_string(),
            project: None,
            pm_session_id: None,
        });
        let body = pr_mutation_body(
            &mut env,
            &PrCommand::EditBody {
                number: 7,
                base: None,
                title: None,
                body: Some("Rewritten description".into()),
                add_labels: vec![],
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            body.lines()
                .filter(|line| line.trim() == "— Codex · Writer 1")
                .count(),
            1,
            "{body}"
        );
        assert_eq!(
            body.lines()
                .filter(|line| line.trim() == "— Grok Build · Writer 2")
                .count(),
            1,
            "{body}"
        );
        env.pr_quarantine_contexts.get_mut(&7).unwrap().body = body.clone();
        let resent = pr_mutation_body(
            &mut env,
            &PrCommand::EditBody {
                number: 7,
                base: None,
                title: None,
                body: Some("Rewritten description".into()),
                add_labels: vec![],
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(resent, body);

        let mut out = String::new();
        let code = run(
            &mut env,
            PrCommand::CommentBody {
                number: 7,
                body: "レビューメモ".to_string(),
            },
            &mut out,
        )
        .expect("pr comment");
        assert_eq!(code, 0, "{out}");
        let comment = env.pr_comments.last().expect("stored comment");
        assert_eq!(comment.0, 7);
        assert!(comment.1.contains("レビューメモ"));
        assert!(!comment.1.contains("editor"));
        assert_eq!(
            comment
                .1
                .lines()
                .filter(|line| line.trim() == "— Grok Build")
                .count(),
            1
        );
    }

    #[test]
    fn autonomous_pr_confirmation_is_refused_and_can_be_corrected() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "session-4237-pr",
        );
        let _legacy = gwt_core::test_support::ScopedEnvOverride::unset(
            crate::autonomous_handoff::GWT_AUTONOMOUS_EXECUTION_ENV,
        );
        let repo = home.path().join("repo");
        std::fs::create_dir(&repo).expect("create repo");
        let mut session = gwt_agent::Session::new(&repo, "develop", gwt_agent::AgentId::Codex);
        session.id = "session-4237-pr".to_string();
        session.launch_route = gwt_agent::LaunchRoute::Autonomous;
        session
            .save(&gwt_core::paths::gwt_sessions_dir())
            .expect("persist autonomous launch route");
        let mut env = crate::cli::TestEnv::new(repo);
        env.seed_pr(7, seeded_pr());
        env.seed_created_pr(seeded_pr());
        seed_readable_pr_body(&mut env);
        let body = "User Verification Result: confirmed\n";
        env.files.insert("body.md".to_string(), body.to_string());

        for command in [
            PrCommand::CreateBody {
                base: s("develop"),
                head: None,
                title: s("fix: autonomous confirmation"),
                body: s(body),
                labels: vec![],
                draft: false,
            },
            PrCommand::EditBody {
                number: 7,
                base: None,
                title: None,
                body: Some(s(body)),
                add_labels: vec![],
            },
            PrCommand::Ready { number: 7 },
            PrCommand::Create {
                base: s("develop"),
                head: None,
                title: s("fix: autonomous confirmation"),
                file: s("body.md"),
                labels: vec![],
                draft: false,
            },
            PrCommand::Edit {
                number: 7,
                base: None,
                title: None,
                file: Some(s("body.md")),
                add_labels: vec![],
            },
        ] {
            let mut out = String::new();
            let code = run(&mut env, command.clone(), &mut out).expect("run PR mutation");
            assert_eq!(
                code, 2,
                "{command:?} accepted autonomous confirmation: {out}"
            );
            assert!(out.contains("confirmed"), "{out}");
            assert!(out.contains("autonomous"), "{out}");
            assert!(out.contains("retry"), "{out}");
            assert!(out.contains("n/a (autonomous)"), "{out}");
            assert!(!out.contains("Deferred PRs stay Draft"), "{out}");
            assert!(env.pr_create_call_log.is_empty(), "create reached GitHub");
            assert!(env.pr_edit_call_log.is_empty(), "edit reached GitHub");
            assert!(env.pr_ready_call_log.is_empty(), "ready reached GitHub");
        }

        let corrected = "User Verification Result: n/a (autonomous)\n";
        let mut out = String::new();
        let code = run(
            &mut env,
            PrCommand::EditBody {
                number: 7,
                base: None,
                title: None,
                body: Some(s(corrected)),
                add_labels: vec![],
            },
            &mut out,
        )
        .expect("retry with autonomous verification");
        assert_eq!(
            code, 0,
            "the same session must be able to correct its result: {out}"
        );
        assert_eq!(env.pr_edit_call_log.len(), 1);
        assert_eq!(env.pr_edit_call_log[0].body.as_deref(), Some(corrected));
    }

    /// SPEC #3835 AC-15: `update-branch` is the PM's only way out of `BEHIND`,
    /// and until now it had no operation behind it — 15 fully green PRs sat
    /// waiting on a step no surface could take (Issue #3835, 2026-09-11).
    #[test]
    fn update_branch_merges_the_base_into_a_behind_pr() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        env.pr_update_branch_outcomes.insert(
            7,
            crate::cli::PrUpdateBranchResult {
                number: 7,
                outcome: crate::cli::PrUpdateBranchOutcome::Updated,
                detail: String::new(),
            },
        );

        let mut out = String::new();
        let code = run(&mut env, PrCommand::UpdateBranch { number: 7 }, &mut out)
            .expect("run pr update-branch");

        assert_eq!(code, 0, "{out}");
        assert_eq!(env.pr_update_branch_call_log, vec![7]);
        assert!(out.contains("updated pull request #7 branch"), "{out}");
        // Issue #7697 AC-5: this operation leaves auto-merge to the merge
        // automation, which arms a reviewed PR only after its PASS verdict.
        assert!(env.pr_auto_merge_call_log.is_empty());
    }

    /// SPEC #3835 AC-15 / FR-007: a conflicting update is refused, not
    /// resolved. The PM reports `CONFLICTED` and hands the work back to the
    /// owner; conflict resolution is never a PM automatic action.
    #[test]
    fn update_branch_refuses_a_conflicting_pr_as_conflicted() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        env.pr_update_branch_outcomes.insert(
            7,
            crate::cli::PrUpdateBranchResult {
                number: 7,
                outcome: crate::cli::PrUpdateBranchOutcome::Conflicted,
                detail: "merge conflict between base and head".to_string(),
            },
        );

        let mut out = String::new();
        let code = run(&mut env, PrCommand::UpdateBranch { number: 7 }, &mut out)
            .expect("run pr update-branch");

        assert_eq!(code, 2, "{out}");
        assert!(out.contains("CONFLICTED"), "{out}");
        assert!(out.contains("owner"), "{out}");
        assert!(
            out.contains("merge conflict between base and head"),
            "GitHub's own wording has to survive to the PM: {out}"
        );
    }

    /// #4326: legacy autonomous deferral no longer blocks either Ready path.
    #[test]
    fn legacy_autonomous_verification_reaches_both_ready_paths() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let session_id = "legacy-ready-4326";
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            session_id,
        );
        let tmp = tempfile::tempdir().expect("tempdir");
        crate::cli::trusted_store::init_git_repo_with_origin(tmp.path());
        assert!(gwt_core::process::hidden_command("git")
            .args(["update-ref", "refs/remotes/origin/develop", "HEAD"])
            .current_dir(tmp.path())
            .status()
            .unwrap()
            .success());
        let mut env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        env.seed_pr(7, seeded_pr());
        env.seed_created_pr(seeded_pr());
        env.pr_quarantine_contexts.insert(
            7,
            crate::cli::pr::PrQuarantineContext {
                number: 7,
                body: format!(
                    "## Verification\n{} {}\n",
                    gwt_git::pr_status::USER_VERIFICATION_RESULT_LABEL,
                    gwt_git::pr_status::DEFERRED_USER_VERIFICATION_RESULT,
                ),
                comments: Vec::new(),
            },
        );

        let mut out = String::new();
        assert_eq!(
            run(&mut env, PrCommand::Ready { number: 7 }, &mut out).unwrap(),
            2,
            "legacy autonomous migration still requires fresh verification: {out}"
        );
        use crate::cli::verification_record as verification;
        verification::save_plan(
            tmp.path(),
            &verification::VerificationPlanRecord::from(verification::VerificationPlanData {
                format_version: Some(1),
                session_id: session_id.to_string(),
                owner_number: None,
                execution_binding: None,
                commands: vec!["git --version".to_string()],
                derived: false,
                worktree_fingerprint: String::new(),
                surfaces: Vec::new(),
                generated_outputs: Vec::new(),
                quarantines: Vec::new(),
                created_at: gwt_core::timestamp::UtcTimestamp::now(),
                content_hash: String::new(),
            }),
        )
        .unwrap();
        verification::run_verification(tmp.path(), session_id, &["git --version".to_string()])
            .unwrap();
        let mut out = String::new();
        let code = run(&mut env, PrCommand::Ready { number: 7 }, &mut out).expect("run pr ready");
        assert_eq!(code, 0, "{out}");
        assert_eq!(env.pr_ready_call_log, vec![7]);

        // Existing autonomous bodies also remain valid at Ready creation.
        let mut out = String::new();
        let code = run(
            &mut env,
            PrCommand::CreateBody {
                base: "develop".to_string(),
                head: None,
                title: "feat: deferred".to_string(),
                body: format!(
                    "{} {}\n",
                    gwt_git::pr_status::USER_VERIFICATION_RESULT_LABEL,
                    gwt_git::pr_status::DEFERRED_USER_VERIFICATION_RESULT,
                ),
                labels: Vec::new(),
                draft: false,
            },
            &mut out,
        )
        .expect("run pr create");
        assert_eq!(code, 0, "{out}");
        assert_eq!(env.pr_create_call_log.len(), 1);
    }

    #[test]
    fn autonomous_ready_format_skew_does_not_request_reverification() {
        let tmp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        crate::cli::trusted_store::init_git_repo_with_origin(tmp.path());
        assert!(gwt_core::process::hidden_command("git")
            .args(["update-ref", "refs/remotes/origin/develop", "HEAD"])
            .current_dir(tmp.path())
            .status()
            .unwrap()
            .success());
        let document = serde_json::json!({
            "format_version": 999,
            "commands": "future representation"
        });
        crate::cli::trusted_store::write(
            tmp.path(),
            "verification-run.json",
            &serde_json::to_vec(&document).unwrap(),
        )
        .unwrap();
        let body = format!(
            "{} {}\n",
            gwt_git::pr_status::USER_VERIFICATION_RESULT_LABEL,
            gwt_git::pr_status::DEFERRED_USER_VERIFICATION_RESULT
        );
        for is_ready in [false, true] {
            let error = ready_verification(tmp.path(), None, &body, is_ready).unwrap_err();
            assert!(
                error.contains("format version 999") && error.contains("upgrade"),
                "{error}"
            );
            assert!(
                !error.contains("verify.run")
                    && !error.contains("verify.plan")
                    && !error.contains("tamper"),
                "{error}"
            );
        }
    }

    #[test]
    fn ci_headed_requires_the_actions_app_and_exact_required_context() {
        let policy =
            |name, app_id| serde_json::json!({"checks": [{"context": name, "app_id": app_id}]});
        assert!(protected_webview_check(&policy(WEBVIEW_CHECK, 15368)));
        assert!(!protected_webview_check(&policy(WEBVIEW_CHECK, 0)));
        assert!(!protected_webview_check(&policy("Build", 15368)));
        assert!(!protected_webview_check(&serde_json::json!({
            "contexts": [WEBVIEW_CHECK]
        })));
    }

    #[test]
    fn autonomous_ready_requires_measured_headed_evidence() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let session_id = "ready-headed-4326";
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            session_id,
        );
        let repo = tempfile::tempdir().unwrap();
        let mut session =
            gwt_agent::Session::new(repo.path(), "work/issue-4326", gwt_agent::AgentId::Codex);
        session.id = session_id.to_string();
        session.launch_route = gwt_agent::LaunchRoute::Autonomous;
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let mut env = crate::cli::TestEnv::new(repo.path().to_path_buf());
        env.seed_pr(7, seeded_pr());
        env.pr_quarantine_contexts.insert(
            7,
            PrQuarantineContext {
                number: 7,
                body: "User Verification Result: n/a (autonomous)\nAgent Visual Check: pass\n"
                    .to_string(),
                comments: Vec::new(),
            },
        );

        let mut out = String::new();
        let code = run(&mut env, PrCommand::Ready { number: 7 }, &mut out).unwrap();
        assert_eq!(
            code, 2,
            "a prose pass cannot stand in for a measured run: {out}"
        );
        assert!(out.contains("measured Chromium E2E"), "{out}");
        assert!(
            out.contains("verify.run"),
            "the refusal must name recovery: {out}"
        );
        assert!(env.pr_ready_call_log.is_empty());

        use crate::cli::verification_record as verification;
        verification::save_plan(
            repo.path(),
            &verification::VerificationPlanRecord::from(verification::VerificationPlanData {
                format_version: Some(1),
                session_id: session_id.to_string(),
                owner_number: None,
                execution_binding: None,
                commands: vec!["git --version".to_string()],
                derived: false,
                worktree_fingerprint: String::new(),
                surfaces: Vec::new(),
                generated_outputs: Vec::new(),
                quarantines: Vec::new(),
                created_at: gwt_core::timestamp::UtcTimestamp::now(),
                content_hash: String::new(),
            }),
        )
        .unwrap();
        let (mut record, _) =
            verification::run_verification(repo.path(), session_id, &["git --version".to_string()])
                .unwrap();
        let delegated = "Headed Evidence: CI\nAgent Visual Check: pending (CI headed)\n";
        assert!(ready_verification(repo.path(), Some(session_id), delegated, false).is_err());
        assert_eq!(
            ready_verification_with_ci(repo.path(), Some(session_id), delegated, false, true)
                .unwrap()
                .unwrap()
                .record_id,
            record.record_id
        );
        // The command fixture stands in for the reporter-tested browser
        // result. The Ready boundary must reject every non-passing shape.
        for (dark, light, failed, expected) in [
            (0, 0, 0, 2),
            (1, 0, 0, 2),
            (0, 1, 0, 2),
            (1, 1, 1, 2),
            (1, 1, 0, 0),
        ] {
            record.commands[0].headed_e2e = Some(verification::headed_e2e::HeadedE2eEvidence {
                chromium_dark_passed: dark,
                chromium_light_passed: light,
                failed,
                status: "passed".to_string(),
                headed_launches: 0,
                artifacts: Vec::new(),
            });
            verification::save(repo.path(), &record).unwrap();
            let mut out = String::new();
            assert_eq!(
                run(&mut env, PrCommand::Ready { number: 7 }, &mut out).unwrap(),
                expected,
                "{out}"
            );
        }
        assert_eq!(env.pr_ready_call_log, vec![7]);
        let mut light_command = record.commands[0].clone();
        light_command
            .headed_e2e
            .as_mut()
            .unwrap()
            .chromium_dark_passed = 0;
        record.commands[0]
            .headed_e2e
            .as_mut()
            .unwrap()
            .chromium_light_passed = 0;
        record.commands.push(light_command);
        verification::save(repo.path(), &record).unwrap();
        let mut out = String::new();
        assert_eq!(
            run(&mut env, PrCommand::Ready { number: 7 }, &mut out).unwrap(),
            0,
            "both themes in the same fresh record must authorize Ready: {out}"
        );
    }

    /// Fixture: a gwt-shaped worktree — an integration base recorded as
    /// `origin/develop` with work continuing on a feature branch — carrying
    /// exactly `changed` as its diff.
    fn ready_gate_worktree(worktree: &std::path::Path, changed: &[(&str, &str)]) {
        crate::cli::trusted_store::init_cargo_repo_with_origin(worktree);
        for args in [
            vec!["update-ref", "refs/remotes/origin/develop", "HEAD"],
            vec!["checkout", "-q", "-b", "work/issue-4510"],
        ] {
            let status = gwt_core::process::hidden_command("git")
                .arg("-C")
                .arg(worktree)
                .args(&args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        }
        for (rel, contents) in changed {
            let path = worktree.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
    }

    fn ready_gate_session(
        worktree: &std::path::Path,
        session_id: &str,
        route: gwt_agent::LaunchRoute,
        monitor_launched: bool,
    ) {
        let mut session =
            gwt_agent::Session::new(worktree, "work/issue-4510", gwt_agent::AgentId::ClaudeCode);
        session.id = session_id.to_string();
        session.launch_route = route;
        if monitor_launched {
            session.launch_args = vec![crate::scheduler::scheduler_launch_prompt(
                crate::LinkedIssueKind::Issue,
                3752,
            )];
        }
        session
            .save(&gwt_core::paths::gwt_sessions_dir())
            .expect("persist ready-gate session");
    }

    /// Test-only diffs need no browser evidence; actual UI changes require
    /// measured browser evidence regardless of whether a human launched them.
    #[test]
    fn a_monitor_launched_test_only_change_reaches_ready_while_manual_ui_still_waits() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());

        // AC-3: the mis-stamped Monitor launch with a test-only diff.
        let session_id = "ready-4510-monitor";
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            session_id,
        );
        let repo = tempfile::tempdir().unwrap();
        ready_gate_worktree(
            repo.path(),
            &[(
                "crates/gwt/playwright/tests/pane-close-latency-live.spec.ts",
                "test('pane close', async () => {});\n",
            )],
        );
        // `Manual` is what the launcher actually wrote for PR #4374's session.
        ready_gate_session(
            repo.path(),
            session_id,
            gwt_agent::LaunchRoute::Manual,
            true,
        );
        let mut env = crate::cli::TestEnv::new(repo.path().to_path_buf());
        env.seed_pr(7, seeded_pr());
        env.pr_quarantine_contexts.insert(
            7,
            PrQuarantineContext {
                number: 7,
                body: "User Verification Result: n/a (autonomous)\n\
                       Agent Visual Check: n/a (no UI surface)\n"
                    .to_string(),
                comments: Vec::new(),
            },
        );
        // The plan records the surfaces `verify.plan` would have derived, so
        // the gate reads the real classification rather than a hand-written one.
        use crate::cli::verification_record as verification;
        let derived = crate::cli::verify_derivation::derive(repo.path()).expect("derive the plan");
        assert_eq!(
            derived.surfaces,
            vec!["frontend-tests".to_string()],
            "the fixture reproduces PR #4374's change set"
        );
        verification::save_plan(
            repo.path(),
            &verification::VerificationPlanRecord::from(verification::VerificationPlanData {
                format_version: Some(1),
                session_id: session_id.to_string(),
                owner_number: None,
                execution_binding: None,
                commands: vec!["git --version".to_string()],
                derived: true,
                worktree_fingerprint: String::new(),
                surfaces: derived.surfaces.clone(),
                generated_outputs: Vec::new(),
                quarantines: Vec::new(),
                created_at: gwt_core::timestamp::UtcTimestamp::now(),
                content_hash: String::new(),
            }),
        )
        .unwrap();
        let (record, _) =
            verification::run_verification(repo.path(), session_id, &["git --version".to_string()])
                .unwrap();
        verification::save(repo.path(), &record).unwrap();

        let mut out = String::new();
        let code = run(&mut env, PrCommand::Ready { number: 7 }, &mut out).unwrap();
        assert_eq!(
            code, 0,
            "a Playwright-spec-only autonomous change has no UI for a human to confirm: {out}"
        );
        assert_eq!(env.pr_ready_call_log, vec![7]);

        // Real UI still requires automated headed evidence, including attended launches.
        let manual_id = "ready-4510-manual";
        let _manual_session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            manual_id,
        );
        let manual_repo = tempfile::tempdir().unwrap();
        ready_gate_worktree(
            manual_repo.path(),
            &[("crates/gwt/web/app.js", "export const x = 1;\n")],
        );
        ready_gate_session(
            manual_repo.path(),
            manual_id,
            gwt_agent::LaunchRoute::Manual,
            false,
        );
        let mut manual_env = crate::cli::TestEnv::new(manual_repo.path().to_path_buf());
        manual_env.seed_pr(7, seeded_pr());
        manual_env.pr_quarantine_contexts.insert(
            7,
            PrQuarantineContext {
                number: 7,
                body: "User Verification Result: n/a (autonomous)\n".to_string(),
                comments: Vec::new(),
            },
        );
        let mut out = String::new();
        let code = run(&mut manual_env, PrCommand::Ready { number: 7 }, &mut out).unwrap();
        assert_eq!(
            code, 2,
            "a real UI change still needs measured evidence: {out}"
        );
        assert!(out.contains("measured Chromium E2E"), "{out}");
        assert!(manual_env.pr_ready_call_log.is_empty());
    }

    /// Issue #4637 AC-6: an autonomous `pr.create` whose diff is only a Node
    /// script outside `crates/gwt/web/` (plus its `.test.mjs`) is not refused
    /// for missing headed E2E — the change renders no UI.
    #[test]
    fn an_autonomous_script_only_change_creates_a_ready_pr_without_headed_e2e() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let session_id = "create-4637-autonomous";
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            session_id,
        );
        let repo = tempfile::tempdir().unwrap();
        ready_gate_worktree(
            repo.path(),
            &[
                ("scripts/coverage-summary.mjs", "export const x = 1;\n"),
                (
                    "scripts/coverage-summary.test.mjs",
                    "test('x', () => {});\n",
                ),
            ],
        );
        ready_gate_session(
            repo.path(),
            session_id,
            gwt_agent::LaunchRoute::Autonomous,
            true,
        );
        use crate::cli::verification_record as verification;
        let derived = crate::cli::verify_derivation::derive(repo.path()).expect("derive the plan");
        assert!(
            !derived.surfaces.contains(&"frontend".to_string()),
            "{:?}",
            derived.surfaces
        );
        verification::save_plan(
            repo.path(),
            &verification::VerificationPlanRecord::from(verification::VerificationPlanData {
                format_version: Some(1),
                session_id: session_id.to_string(),
                owner_number: None,
                execution_binding: None,
                commands: vec!["git --version".to_string()],
                derived: true,
                worktree_fingerprint: String::new(),
                surfaces: derived.surfaces.clone(),
                generated_outputs: Vec::new(),
                quarantines: Vec::new(),
                created_at: gwt_core::timestamp::UtcTimestamp::now(),
                content_hash: String::new(),
            }),
        )
        .unwrap();
        let (record, _) =
            verification::run_verification(repo.path(), session_id, &["git --version".to_string()])
                .unwrap();
        verification::save(repo.path(), &record).unwrap();

        let mut env = crate::cli::TestEnv::new(repo.path().to_path_buf());
        env.seed_created_pr(seeded_pr());
        let mut out = String::new();
        let code = run(
            &mut env,
            PrCommand::CreateBody {
                base: "develop".to_string(),
                head: None,
                title: "fix: coverage summary".to_string(),
                body: "User Verification Result: n/a (autonomous)\n\
                       Agent Visual Check: n/a (no UI surface)\n"
                    .to_string(),
                labels: vec![],
                draft: false,
            },
            &mut out,
        )
        .unwrap();
        assert_eq!(code, 0, "a script-only change has no UI surface: {out}");
        assert!(!out.contains("measured Chromium E2E"), "{out}");
    }

    /// A Draft of `work/issue-42` whose producer verified its pushed head, seen
    /// by the registered PM. The guards drop in reverse order of their making.
    struct PmReadyFixture {
        env: crate::cli::TestEnv,
        pm_path: std::path::PathBuf,
        record: crate::cli::verification_record::VerificationRunRecord,
        producer: &'static str,
        _pm: gwt_core::test_support::ScopedEnvOverride,
        _producer: gwt_core::test_support::ScopedEnvOverride,
        fixture: crate::cli::verification_record::tests::WorkEventGitFixture,
        _home_guard: gwt_core::test_support::ScopedGwtHome,
        _home: tempfile::TempDir,
        _lock: gwt_core::test_support::EnvLockGuard,
    }

    fn pm_ready_fixture() -> PmReadyFixture {
        use crate::cli::verification_record as verification;
        let lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let home_guard = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let fixture = verification::tests::WorkEventGitFixture::tracked();
        let git = |args: &[&str]| {
            let output = gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(&fixture.repo)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["branch", "-m", "work/issue-42"]);
        git(&[
            "push",
            "-q",
            "origin",
            "HEAD:refs/heads/develop",
            "work/issue-42",
        ]);
        let producer = "ready-producer-4326";
        let identity = initialize_pr_generation_authority(&fixture.repo, producer);
        persist_pr_generation_session(&fixture.repo, producer, identity.clone());
        enable_autonomous_pr_session(&fixture.repo, producer);
        let producer_guard =
            gwt_core::test_support::ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, producer);
        verification::save_plan(
            &fixture.repo,
            &verification::VerificationPlanRecord::from(verification::VerificationPlanData {
                format_version: Some(1),
                session_id: producer.into(),
                owner_number: Some(42),
                execution_binding: Some(identity),
                commands: vec!["git --version".into()],
                derived: false,
                worktree_fingerprint: String::new(),
                surfaces: Vec::new(),
                generated_outputs: Vec::new(),
                quarantines: Vec::new(),
                created_at: gwt_core::timestamp::UtcTimestamp::now(),
                content_hash: String::new(),
            }),
        )
        .unwrap();
        let (record, _) =
            verification::run_verification(&fixture.repo, producer, &["git --version".into()])
                .unwrap();
        verification::save(&fixture.repo, &record).unwrap();
        let pm_path = crate::pm_registry::pm_worktree_path_for_repo_path(&fixture.repo);
        std::fs::create_dir_all(pm_path.parent().unwrap()).unwrap();
        git(&[
            "worktree",
            "add",
            "--detach",
            "-q",
            pm_path.to_str().unwrap(),
            "HEAD",
        ]);
        let pm_id = "registered-pm-ready-4326";
        crate::pm_registry::save_pm_prefs(
            &crate::pm_registry::pm_prefs_path_for_repo_path(&fixture.repo),
            &crate::pm_registry::PmPrefs {
                registration: Some(crate::pm_registry::PmRegistration {
                    session_id: pm_id.into(),
                    agent_id: "codex".into(),
                    worktree_path: pm_path.to_str().unwrap().into(),
                    created_at: None,
                    consecutive_crashes: 0,
                    next_not_before: None,
                }),
                ..Default::default()
            },
        )
        .unwrap();
        let pm_guard =
            gwt_core::test_support::ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, pm_id);
        let mut env = crate::cli::TestEnv::new(pm_path.clone());
        seed_prepared_completion_pr(
            &mut env,
            &fixture.repo,
            record.verified_head.as_deref().unwrap(),
        );
        let snapshot = env.completion_prs.get_mut(&7).unwrap();
        snapshot.inventory.is_draft = true;
        snapshot.inventory.ci_status = "PENDING".into();
        snapshot.inventory.body = "User Verification Result: deferred (autonomous execution)\nAgent Visual Check: n/a (no UI surface)\n".into();
        env.pr_quarantine_contexts.insert(
            7,
            PrQuarantineContext {
                number: 7,
                body: snapshot.inventory.body.clone(),
                comments: vec![],
            },
        );
        PmReadyFixture {
            env,
            pm_path,
            record,
            producer,
            _pm: pm_guard,
            _producer: producer_guard,
            fixture,
            _home_guard: home_guard,
            _home: home,
            _lock: lock,
        }
    }

    /// Issue #9983 (pr-lifecycle-monitoring AC-019): `pr.list` offers
    /// `pr.ready` exactly when `pr.ready` accepts the same Draft. A Draft whose
    /// producer is not proven is refused with the reason and the way back, and
    /// nothing on GitHub changes.
    #[test]
    fn the_listed_promotion_and_the_pm_ready_gate_agree_on_the_producer() {
        let ready = pm_ready_fixture();
        let PmReadyFixture {
            mut env,
            record,
            fixture,
            ..
        } = ready;
        let verified = record.verified_head.clone().unwrap();
        let verification_path = crate::cli::verification_record::state_path(&fixture.repo);
        let listed = |env: &mut crate::cli::TestEnv, head_known: bool| {
            let snapshot = &env.completion_prs[&7];
            let mut item = seeded_inventory_item();
            item.is_draft = true;
            item.lifecycle = "READY_TO_PROMOTE".into();
            item.default_action = "mark ready".into();
            item.default_action_executable = true;
            item.default_action_operation = Some("pr.ready".into());
            item.blocker = None;
            item.fallback = None;
            item.body = snapshot.inventory.body.clone();
            item.head_ref_name = snapshot.inventory.head_ref_name.clone();
            item.head_sha = head_known.then(|| snapshot.head_sha.clone());
            env.seed_pr_inventory(vec![item]);
            let mut out = String::new();
            let list = PrCommand::List {
                stale_after_hours: None,
                escalate_after_cycles: None,
                refresh: false,
                include: None,
                force_reason: None,
            };
            assert_eq!(run(env, list, &mut out).unwrap(), 0, "{out}");
            let payload: serde_json::Value = serde_json::from_str(&out).unwrap();
            payload["pull_requests"][0].clone()
        };

        for (head, sha, blocker, told) in [
            // The commit is the verified one: an equal tip proves no producer.
            (
                "claude/review-slice-scope",
                verified.clone(),
                "producer_unmanaged_head",
                "managed Issue head",
            ),
            (
                "work/issue-9999",
                verified.clone(),
                "producer_unknown",
                "producing holder",
            ),
            (
                "work/issue-42",
                "a".repeat(40),
                "producer_head_mismatch",
                "complete pushed head",
            ),
        ] {
            let snapshot = env.completion_prs.get_mut(&7).unwrap();
            snapshot.inventory.head_ref_name = head.into();
            snapshot.head_sha = sha;
            let row = listed(&mut env, true);
            assert_eq!(row["lifecycle"], "READY_TO_PROMOTE", "{row}");
            assert_eq!(row["default_action_executable"], false, "{row}");
            assert!(row["default_action_operation"].is_null(), "{row}");
            assert_eq!(row["blocker"], blocker, "{row}");
            let fallback = row["fallback"].as_str().unwrap();
            assert!(fallback.contains(told), "{row}");
            assert!(fallback.contains("owning Session"), "{row}");

            let mut out = String::new();
            assert_eq!(
                run(&mut env, PrCommand::Ready { number: 7 }, &mut out).unwrap(),
                2,
                "{out}"
            );
            assert!(out.contains(fallback), "the same answer: {out}\n{row}");
        }

        let snapshot = env.completion_prs.get_mut(&7).unwrap();
        snapshot.inventory.head_ref_name = "work/issue-42".into();
        snapshot.head_sha = verified;
        assert_eq!(
            listed(&mut env, false)["blocker"],
            "producer_unknown",
            "a head the read did not return is unknown, not different"
        );

        let evidence = std::fs::read(&verification_path).unwrap();
        let stored = crate::cli::verification_record::load(&fixture.repo)
            .unwrap()
            .unwrap();
        let mut foreign = stored.clone();
        foreign.verified_head = Some("b".repeat(40));
        crate::cli::verification_record::save(&fixture.repo, &foreign).unwrap();
        let row = listed(&mut env, true);
        assert_eq!(row["blocker"], "producer_evidence_refused", "{row}");
        let mut out = String::new();
        assert_eq!(
            run(&mut env, PrCommand::Ready { number: 7 }, &mut out).unwrap(),
            2,
            "{out}"
        );
        assert!(out.contains(row["fallback"].as_str().unwrap()), "{out}");
        assert!(env.pr_ready_call_log.is_empty(), "no refusal reached GitHub");
        assert!(env.pr_comments.is_empty(), "no refusal reached GitHub");

        crate::cli::verification_record::save(&fixture.repo, &stored).unwrap();
        assert_eq!(std::fs::read(&verification_path).unwrap(), evidence);
        let row = listed(&mut env, true);
        assert_eq!(row["default_action_executable"], true, "{row}");
        assert_eq!(row["default_action_operation"], "pr.ready", "{row}");
        assert!(row["blocker"].is_null(), "{row}");
        let mut out = String::new();
        assert_eq!(
            run(&mut env, PrCommand::Ready { number: 7 }, &mut out).unwrap(),
            0,
            "{out}"
        );
        assert_eq!(env.pr_ready_call_log, vec![7]);
    }

    #[test]
    fn registered_pm_readies_a_draft_using_the_producing_sessions_evidence() {
        use crate::cli::verification_record as verification;
        let ready = pm_ready_fixture();
        let PmReadyFixture {
            mut env,
            pm_path,
            record,
            producer,
            fixture,
            ..
        } = ready;
        let protected = [
            crate::cli::execution_state::state_path(&fixture.repo),
            verification::state_path(&fixture.repo),
            gwt_core::paths::gwt_sessions_dir().join(format!("{producer}.toml")),
        ];
        let before = protected
            .iter()
            .map(std::fs::read)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let mut out = String::new();
        assert_eq!(
            run(&mut env, PrCommand::Ready { number: 7 }, &mut out).unwrap(),
            0,
            "registered PM uses producer evidence, and CI continues to gate merge: {out}"
        );
        assert!(verification::load(&pm_path).unwrap().is_none());
        assert_eq!(
            protected
                .iter()
                .map(std::fs::read)
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
            before
        );
        env.completion_prs.get_mut(&7).unwrap().inventory.is_draft = true;
        for (open_threads, told) in [
            (Some(2), "2 unresolved review"),
            (None, "could not be read"),
        ] {
            let pr = env.completion_prs.get_mut(&7).unwrap();
            pr.inventory.unresolved_review_threads = open_threads;
            let mut out = String::new();
            assert_eq!(
                run(&mut env, PrCommand::Ready { number: 7 }, &mut out).unwrap(),
                2,
                "{out}"
            );
            assert!(out.contains(told), "{out}");
        }
        assert_eq!(
            env.pr_ready_call_log,
            vec![7],
            "an open remark keeps it a draft"
        );
        let pr = env.completion_prs.get_mut(&7).unwrap();
        pr.inventory.unresolved_review_threads = Some(0);
        let prefs_path = crate::pm_registry::pm_prefs_path_for_repo_path(&fixture.repo);
        let registered_prefs = crate::pm_registry::load_pm_prefs(&prefs_path).unwrap();
        let revoke_path = prefs_path.clone();
        let revoke_on_read = env.completion_pr_call_log.len() + 2;
        env.completion_pr_read_hook = Some(Box::new(move |reads| {
            if reads == revoke_on_read {
                crate::pm_registry::save_pm_prefs(
                    &revoke_path,
                    &crate::pm_registry::PmPrefs::default(),
                )
                .unwrap();
            }
        }));
        let mut out = String::new();
        assert_eq!(
            run(&mut env, PrCommand::Ready { number: 7 }, &mut out).unwrap(),
            2,
            "PM deregistered during remote read cannot dispatch Ready: {out}"
        );
        assert_eq!(env.pr_ready_call_log, vec![7]);
        env.completion_pr_read_hook = None;
        crate::pm_registry::save_pm_prefs(&prefs_path, &registered_prefs).unwrap();
        {
            let _foreign = gwt_core::test_support::ScopedEnvOverride::set(
                gwt_agent::GWT_SESSION_ID_ENV,
                "not-the-registered-pm",
            );
            let mut out = String::new();
            assert_eq!(
                run(&mut env, PrCommand::Ready { number: 7 }, &mut out).unwrap(),
                2,
                "{out}"
            );
        }
        env.completion_prs.get_mut(&7).unwrap().head_sha = "a".repeat(40);
        let mut out = String::new();
        assert_eq!(
            run(&mut env, PrCommand::Ready { number: 7 }, &mut out).unwrap(),
            2,
            "PM cannot promote an unverified remote head: {out}"
        );
        env.completion_prs.get_mut(&7).unwrap().head_sha = record.verified_head.clone().unwrap();
        std::fs::write(fixture.repo.join("product.rs"), "pub fn changed() {}\n").unwrap();
        let mut out = String::new();
        assert_eq!(
            run(&mut env, PrCommand::Ready { number: 7 }, &mut out).unwrap(),
            2,
            "PM cannot promote stale evidence after source changes: {out}"
        );
        assert!(out.contains("complete pushed head"), "{out}");
        assert_eq!(env.pr_ready_call_log, vec![7]);
    }

    #[test]
    fn manual_ui_ready_uses_measured_evidence_without_human_confirmation() {
        use crate::cli::verification_record as verification;
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let session_id = "ready-manual-4326";
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            session_id,
        );
        let repo = tempfile::tempdir().unwrap();
        ready_gate_worktree(
            repo.path(),
            &[("crates/gwt/web/app.js", "export const x = 1;\n")],
        );
        ready_gate_session(
            repo.path(),
            session_id,
            gwt_agent::LaunchRoute::Manual,
            false,
        );
        verification::save_plan(
            repo.path(),
            &verification::VerificationPlanRecord::from(verification::VerificationPlanData {
                format_version: Some(1),
                session_id: session_id.into(),
                owner_number: None,
                execution_binding: None,
                commands: vec!["git --version".into()],
                derived: false,
                worktree_fingerprint: String::new(),
                surfaces: Vec::new(),
                generated_outputs: Vec::new(),
                quarantines: Vec::new(),
                created_at: gwt_core::timestamp::UtcTimestamp::now(),
                content_hash: String::new(),
            }),
        )
        .unwrap();
        let (mut record, _) =
            verification::run_verification(repo.path(), session_id, &["git --version".into()])
                .unwrap();
        record.commands[0].headed_e2e = Some(verification::headed_e2e::HeadedE2eEvidence {
            chromium_dark_passed: 1,
            chromium_light_passed: 1,
            failed: 0,
            status: "passed".into(),
            headed_launches: 0,
            artifacts: Vec::new(),
        });
        verification::save(repo.path(), &record).unwrap();
        let mut env = crate::cli::TestEnv::new(repo.path().to_path_buf());
        env.seed_pr(7, seeded_pr());
        for user_result in [
            "",
            "User Verification Result: pending\n",
            "User Verification Result: deferred (human verification pending)\n",
            "User Verification Result: confirmed\n",
        ] {
            env.pr_quarantine_contexts.insert(
                7,
                PrQuarantineContext {
                    number: 7,
                    body: format!("{user_result}Agent Visual Check: pass\n"),
                    comments: vec![],
                },
            );
            let mut out = String::new();
            assert_eq!(
                run(&mut env, PrCommand::Ready { number: 7 }, &mut out).unwrap(),
                0,
                "human verification is optional when measured UI evidence passes: {out}"
            );
        }
        env.pr_quarantine_contexts.get_mut(&7).unwrap().body =
            "User Verification Result: rejected(observed behavior failed)\nAgent Visual Check: pass\n".into();
        let mut out = String::new();
        assert_eq!(
            run(&mut env, PrCommand::Ready { number: 7 }, &mut out).unwrap(),
            2,
            "{out}"
        );
        assert!(out.contains("recorded user verification failure"), "{out}");
        env.pr_quarantine_contexts.get_mut(&7).unwrap().body =
            "User Verification Result: confirmed\nAgent Visual Check: pass\n".into();
        record.commands[0].headed_e2e = None;
        verification::save(repo.path(), &record).unwrap();
        let mut out = String::new();
        assert_eq!(
            run(&mut env, PrCommand::Ready { number: 7 }, &mut out).unwrap(),
            2,
            "{out}"
        );
        assert!(
            out.contains("measured Chromium E2E"),
            "human confirmation cannot replace measured evidence: {out}"
        );
        assert_eq!(env.pr_ready_call_log, vec![7; 4]);
    }

    /// An unreadable body cannot establish the automated verification verdict,
    /// so Ready requires a successful read.
    #[test]
    fn unreadable_user_verification_keeps_its_pr_draft() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        env.seed_pr(7, seeded_pr());

        let mut out = String::new();
        let code = run(&mut env, PrCommand::Ready { number: 7 }, &mut out).expect("run pr ready");
        assert_eq!(code, 2, "{out}");
        assert!(out.contains("PR body is unreadable"), "{out}");
        assert!(out.contains("retry"), "{out}");
        assert!(
            env.pr_ready_call_log.is_empty(),
            "an unreadable body must refuse before the Ready mutation"
        );
    }

    /// An existing recorded human result remains valid as optional history.
    #[test]
    fn a_settled_user_verification_still_reaches_ready() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = tempfile::tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "session-4237-manual",
        );
        let _legacy = gwt_core::test_support::ScopedEnvOverride::set(
            crate::autonomous_handoff::GWT_AUTONOMOUS_EXECUTION_ENV,
            "1",
        );
        let mut session = gwt_agent::Session::new(tmp.path(), "develop", gwt_agent::AgentId::Codex);
        session.id = "session-4237-manual".to_string();
        session.launch_route = gwt_agent::LaunchRoute::Manual;
        session
            .save(&gwt_core::paths::gwt_sessions_dir())
            .expect("persist manual launch route");
        seed_non_ui_pr_repo(tmp.path());
        let mut env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        env.seed_pr(7, seeded_pr());
        env.seed_created_pr(seeded_pr());
        env.pr_quarantine_contexts.insert(
            7,
            crate::cli::pr::PrQuarantineContext {
                number: 7,
                body: "## Verification\nUser Verification Result: confirmed\n".to_string(),
                comments: Vec::new(),
            },
        );

        let mut out = String::new();
        let code = run(&mut env, PrCommand::Ready { number: 7 }, &mut out).expect("run pr ready");
        assert_eq!(code, 0, "{out}");
        assert_eq!(env.pr_ready_call_log, vec![7]);
    }

    #[test]
    fn pr_family_ready_dispatch_through_env() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session =
            gwt_core::test_support::ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
        let _legacy = gwt_core::test_support::ScopedEnvOverride::unset("GWT_AUTONOMOUS_EXECUTION");
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        env.seed_pr(7, seeded_pr());
        seed_readable_pr_body(&mut env);

        // managed-hooks-v2 FR-263: an open remark keeps it a draft, also when
        // the code under it has changed since.
        let thread = |is_resolved, is_outdated| crate::cli::PrReviewThread {
            id: "thread".into(),
            is_resolved,
            is_outdated,
            path: "src/lib.rs".into(),
            line: None,
            comments: Vec::new(),
        };
        env.pr_review_threads
            .insert(7, vec![thread(true, false), thread(false, true)]);
        let mut out = String::new();
        let code = run(&mut env, PrCommand::Ready { number: 7 }, &mut out).expect("run pr ready");
        assert_eq!(code, 2, "{out}");
        assert!(out.contains("1 unresolved review thread"), "{out}");
        assert!(env.pr_ready_call_log.is_empty());
        env.pr_review_threads
            .insert(7, vec![thread(true, false), thread(true, true)]);

        let mut out = String::new();
        let code = run(&mut env, PrCommand::Ready { number: 7 }, &mut out).expect("run pr ready");
        assert_eq!(code, 0);
        assert!(
            out.contains("marked pull request #7 ready for review"),
            "unexpected ready output: {out}"
        );
        assert!(out.contains("#7 [OPEN] CLI family split"));
        assert_eq!(env.pr_ready_call_log, vec![7]);
    }

    #[test]
    fn pr_create_refuses_draft_before_any_external_dispatch() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session =
            gwt_core::test_support::ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut env = crate::cli::TestEnv::new(tmp.path().to_path_buf());
        let mut out = String::new();
        let code = run(
            &mut env,
            PrCommand::CreateBody {
                base: "develop".into(),
                head: None,
                title: "fix: verified".into(),
                body: "## Verification\nPASS".into(),
                labels: Vec::new(),
                draft: true,
            },
            &mut out,
        )
        .expect("run create");
        assert_eq!(code, 2, "{out}");
        assert!(out.contains("Draft PRs are prohibited"), "{out}");
        assert!(env.pr_create_call_log.is_empty());
    }

    #[test]
    fn pr_family_current_preserves_workspace_pr_metadata() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("home");
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).expect("create repo");
        assert!(gwt_core::process::hidden_command("git")
            .args(["init", "-b", "work/20260507-0808"])
            .current_dir(&repo)
            .status()
            .expect("init git")
            .success());
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut env = crate::cli::TestEnv::new(home.path().join("cache"));
        env.repo_path = repo.clone();
        env.seed_current_pr(Some(gwt_git::PrStatus {
            head_ref_name: String::new(),
            check_counts: None,
            number: 2538,
            title: "Active Work title".to_string(),
            state: gwt_git::pr_status::PrState::Open,
            url: "https://github.com/akiojin/gwt/pull/2538".to_string(),
            created_at: Some("2026-05-07T08:20:00Z".parse().expect("created_at")),
            ci_status: "PENDING".to_string(),
            mergeable: "UNKNOWN".to_string(),
            merge_state_status: "UNKNOWN".to_string(),
            review_status: "REVIEW_REQUIRED".to_string(),
        }));
        let mut projection =
            gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&repo);
        projection.git_details = Some(gwt_core::workspace_projection::GitDetails {
            branch: Some("work/20260507-0808".to_string()),
            worktree_path: Some(repo.clone()),
            base_branch: Some("origin/develop".to_string()),
            pr_number: None,
            pr_state: None,
            pr_url: None,
            pr_created_at: None,
            created_by_start_work: true,
            created_at: gwt_core::timestamp::UtcTimestamp::now(),
        });
        gwt_core::workspace_projection::save_workspace_projection(&repo, &projection)
            .expect("save projection");

        let mut out = String::new();
        let code = run(&mut env, PrCommand::Current, &mut out).expect("run pr current");

        assert_eq!(code, 0);
        assert!(out.contains("#2538 [OPEN] Active Work title"));
        let projection = gwt_core::workspace_projection::load_workspace_projection(&repo)
            .expect("load projection")
            .expect("projection");
        let details = projection.git_details.expect("git details");
        assert_eq!(details.branch.as_deref(), Some("work/20260507-0808"));
        assert_eq!(details.base_branch.as_deref(), Some("origin/develop"));
        assert_eq!(details.pr_number, None);
        assert_eq!(details.pr_state, None);
        assert_eq!(details.pr_url, None);
        assert_eq!(details.pr_created_at, None);
    }

    fn assert_pr_command_writes_work_event_pr_metadata(command: PrCommand) {
        assert_pr_metadata_target(command, false);
    }

    #[test]
    fn pr_metadata_current_preserves_work_from_subdirectory() {
        assert_pr_metadata_target_from_directory(PrCommand::Current, true, true);
    }

    fn assert_pr_metadata_target(command: PrCommand, foreign_current: bool) {
        assert_pr_metadata_target_from_directory(command, foreign_current, false);
    }

    fn assert_pr_metadata_target_from_directory(
        command: PrCommand,
        foreign_current: bool,
        subdirectory: bool,
    ) {
        assert_pr_metadata_delivery(command, foreign_current, subdirectory, false);
    }

    fn assert_pr_metadata_delivery(
        command: PrCommand,
        foreign_current: bool,
        subdirectory: bool,
        detached_delivery: bool,
    ) {
        let read_only = matches!(command, PrCommand::Current);
        let foreign_ready = matches!(command, PrCommand::Ready { number: 999 });
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _spawn_host = crate::cli::test_support::declare_inherited_spawn_host();
        let _legacy = gwt_core::test_support::ScopedEnvOverride::unset(
            crate::autonomous_handoff::GWT_AUTONOMOUS_EXECUTION_ENV,
        );
        let home = tempfile::tempdir().expect("home");
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).expect("create repo");
        {
            let status = gwt_core::process::hidden_command("git")
                .args(["init", "-b", "work/issue-3640"])
                .current_dir(&repo)
                .status()
                .expect("initialize current branch fixture");
            assert!(status.success());
        }
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "pr-metadata-session",
        );
        if detached_delivery {
            crate::cli::trusted_store::init_git_repo_with_origin(&repo);
            let identity = initialize_pr_generation_authority(&repo, "pr-metadata-session");
            persist_pr_generation_session(&repo, "pr-metadata-session", identity);
        }
        seed_non_ui_pr_repo(&repo);
        let mut env = crate::cli::TestEnv::new(home.path().join("cache"));
        env.repo_path = repo.clone();
        let pr = gwt_git::PrStatus {
            check_counts: None,
            number: 3672,
            title: "Work event PR metadata".to_string(),
            state: gwt_git::pr_status::PrState::Open,
            url: "https://github.com/akiojin/gwt/pull/3672".to_string(),
            head_ref_name: "work/issue-3640".to_string(),
            created_at: Some("2026-08-19T08:20:00Z".parse().expect("created_at")),
            ci_status: "PENDING".to_string(),
            mergeable: "UNKNOWN".to_string(),
            merge_state_status: "UNKNOWN".to_string(),
            review_status: "REVIEW_REQUIRED".to_string(),
        };
        env.seed_current_pr(Some(pr.clone()));
        env.seed_created_pr(pr.clone());
        if foreign_ready {
            let mut foreign_pr = pr.clone();
            foreign_pr.number = 999;
            foreign_pr.head_ref_name = "work/foreign".to_string();
            env.seed_pr(999, foreign_pr);
        }
        env.seed_pr(pr.number, pr);
        env.pr_quarantine_contexts.insert(
            if foreign_ready { 999 } else { 3672 },
            PrQuarantineContext {
                number: if foreign_ready { 999 } else { 3672 },
                body: "User Verification Result: confirmed\n".to_string(),
                comments: Vec::new(),
            },
        );
        let mut projection =
            gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&repo);
        projection.id = "work-work-issue-3640".to_string();
        projection.git_details = Some(gwt_core::workspace_projection::GitDetails {
            branch: Some("work/issue-3640".to_string()),
            worktree_path: Some(repo.clone()),
            base_branch: Some("origin/develop".to_string()),
            pr_number: matches!(command, PrCommand::EditBody { .. }).then_some(3672),
            pr_state: None,
            pr_url: None,
            pr_created_at: None,
            created_by_start_work: true,
            created_at: gwt_core::timestamp::UtcTimestamp::now(),
        });
        projection
            .agents
            .push(gwt_core::workspace_projection::WorkspaceAgentSummary {
                session_id: "pr-metadata-session".to_string(),
                window_id: None,
                agent_id: "codex".to_string(),
                display_name: "Codex".to_string(),
                status_category: gwt_core::workspace_projection::WorkspaceStatusCategory::Blocked,
                current_focus: None,
                title_summary: None,
                worktree_path: Some(repo.clone()),
                branch: Some("work/issue-3640".to_string()),
                last_board_entry_id: None,
                last_board_entry_kind: None,
                coordination_scope: None,
                affiliation_status:
                    gwt_core::workspace_projection::WorkspaceAgentAffiliationStatus::Assigned,
                workspace_id: Some("work-work-issue-3640".to_string()),
                updated_at: gwt_core::timestamp::UtcTimestamp::now(),
            });
        if foreign_current {
            projection.id = "foreign-work".to_string();
            let details = projection.git_details.as_mut().expect("details");
            details.branch = Some("work/foreign".to_string());
            details.worktree_path = Some(home.path().join("foreign"));
            details.pr_number = Some(999);
        }
        if detached_delivery {
            projection.agents.clear();
        }
        gwt_core::workspace_projection::save_workspace_projection(&repo, &projection)
            .expect("save projection");
        let mut start = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Start,
            "work-work-issue-3640",
            "2026-08-19T01:00:00Z".parse().expect("start time"),
        );
        start.agent_session_id = Some("pr-metadata-session".to_string());
        start.agent_id = Some("codex".to_string());
        start.owner = Some("Issue #42".to_string());
        start.title = Some("Issue 3640".to_string());
        start.status_category =
            Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Blocked);
        start.execution_container = Some(
            gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
                branch: Some("work/issue-3640".to_string()),
                worktree_path: Some(repo.clone()),
                pr_number: None,
                pr_url: None,
                pr_state: None,
            },
        );
        gwt_core::workspace_projection::record_workspace_work_event(&repo, start)
            .expect("seed start event");
        if detached_delivery {
            let mut done = gwt_core::workspace_projection::WorkEvent::new(
                gwt_core::workspace_projection::WorkEventKind::Done,
                "work-work-issue-3640",
                "2026-08-19T02:00:00Z".parse().expect("done time"),
            );
            done.agent_session_id = Some("pr-metadata-session".to_string());
            done.status_category =
                Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Done);
            gwt_core::workspace_projection::record_workspace_work_event(&repo, done)
                .expect("seed pre-PR done event");
        }

        if subdirectory {
            env.repo_path = repo.join("nested");
            std::fs::create_dir_all(&env.repo_path).expect("create nested cwd");
        }
        if detached_delivery
            && matches!(
                &command,
                PrCommand::Ready { .. }
                    | PrCommand::Create { draft: false, .. }
                    | PrCommand::CreateBody { draft: false, .. }
            )
        {
            // Ready metadata delivery is independent of the host's free disk space.
            gwt_config::Settings::update_global(|settings| {
                settings.verification.disk_budget_bytes = Some(0);
                settings.build_artifact_gc.below_bytes = 0;
                settings.build_artifact_gc.below_percent = 0;
                Ok(())
            })
            .expect("fixture disk admission");
            if let PrCommand::Ready { number } = &command {
                env.pr_quarantine_contexts.insert(
                    *number,
                    PrQuarantineContext {
                        number: *number,
                        body: "User Verification Result: confirmed\n".to_string(),
                        comments: Vec::new(),
                    },
                );
            }
            let mut verification_output = String::new();
            for verification in [
                crate::cli::verification_record::VerifyCommand::Plan {
                    commands: vec![s("git --version")],
                    derive: false,
                },
                crate::cli::verification_record::VerifyCommand::Run {
                    commands: vec![s("git --version")],
                    max_wait_secs: None,
                    headed_e2e_commands: Vec::new(),
                    user_verification_result: None,
                },
            ] {
                assert_eq!(
                    crate::cli::verification_record::run(
                        &mut env,
                        verification,
                        &mut verification_output,
                    )
                    .unwrap(),
                    0,
                    "{verification_output}"
                );
            }
        }
        let before_current = gwt_core::workspace_projection::load_workspace_projection(&repo)
            .expect("snapshot current");
        let before_works = gwt_core::workspace_projection::load_workspace_work_items(&repo)
            .expect("snapshot Works");
        let mut out = String::new();
        let code = run(&mut env, command, &mut out).expect("run pr command");
        assert_eq!(code, 0, "{out}");

        if read_only {
            assert_eq!(
                gwt_core::workspace_projection::load_workspace_projection(&repo).unwrap(),
                before_current
            );
            assert_eq!(
                gwt_core::workspace_projection::load_workspace_work_items(&repo).unwrap(),
                before_works
            );
            return;
        }

        let work_items = gwt_core::workspace_projection::load_workspace_work_items(&repo)
            .expect("load work items")
            .expect("work items");
        let item = work_items
            .work_items
            .iter()
            .find(|item| item.id == "work-work-issue-3640")
            .expect("work item");
        let container = item
            .execution_containers
            .iter()
            .find(|container| container.branch.as_deref() == Some("work/issue-3640"))
            .expect("execution container");
        if foreign_ready {
            assert_eq!(container.pr_number, None);
            assert!(item
                .events
                .iter()
                .all(|event| { event.kind != gwt_core::workspace_projection::WorkEventKind::Pr }));
            return;
        }
        assert_eq!(
            item.status_category,
            if detached_delivery {
                gwt_core::workspace_projection::WorkspaceStatusCategory::Done
            } else {
                gwt_core::workspace_projection::WorkspaceStatusCategory::Blocked
            },
            "metadata synchronization must preserve the Work status"
        );
        assert_eq!(container.pr_number, Some(3672));
        assert_eq!(
            container.pr_url.as_deref(),
            Some("https://github.com/akiojin/gwt/pull/3672")
        );
        assert_eq!(container.pr_state.as_deref(), Some("OPEN"));
        assert!(
            item.events.iter().any(|event| {
                event.kind == gwt_core::workspace_projection::WorkEventKind::Pr
                    && event
                        .execution_container
                        .as_ref()
                        .is_some_and(|container| container.pr_number == Some(3672))
            }),
            "PR sync must append a Work event that carries PR metadata: {:?}",
            item.events
                .iter()
                .map(|event| (event.kind, event.execution_container.clone()))
                .collect::<Vec<_>>()
        );

        if foreign_current {
            let current = gwt_core::workspace_projection::load_workspace_projection(&repo)
                .expect("load current")
                .expect("current");
            assert_eq!(current.id, "foreign-work");
            assert_eq!(
                current.git_details.expect("foreign details").pr_number,
                Some(999)
            );
            assert!(!work_items.work_items.iter().any(|item| {
                item.id == "foreign-work"
                    && item.events.iter().any(|event| {
                        event
                            .execution_container
                            .as_ref()
                            .is_some_and(|c| c.pr_number == Some(3672))
                    })
            }));
        }
        let event_count = item.events.len();
        run(&mut env, PrCommand::Current, &mut out).expect("repeat PR sync");
        let repeated = gwt_core::workspace_projection::load_workspace_work_items(&repo)
            .expect("reload Work")
            .expect("Work projection");
        let item = repeated
            .work_items
            .iter()
            .find(|item| item.id == "work-work-issue-3640")
            .expect("same Work");
        assert_eq!(
            item.events.len(),
            event_count,
            "unchanged PR sync is idempotent"
        );
    }

    #[test]
    fn pr_family_current_preserves_work_event_pr_metadata() {
        assert_pr_command_writes_work_event_pr_metadata(PrCommand::Current);
    }

    #[test]
    fn pr_family_create_writes_work_event_pr_metadata() {
        assert_pr_command_writes_work_event_pr_metadata(PrCommand::CreateBody {
            base: "develop".to_string(),
            head: None,
            title: "Work event PR metadata".to_string(),
            body: "Regression coverage".to_string(),
            labels: vec![],
            draft: false,
        });
    }

    #[test]
    fn pr_family_edit_writes_work_event_pr_metadata() {
        assert_pr_command_writes_work_event_pr_metadata(PrCommand::EditBody {
            number: 3672,
            base: None,
            title: Some("Updated PR".to_string()),
            body: None,
            add_labels: vec![],
        });
    }

    #[test]
    fn pr_metadata_ready_writes_work_event_for_matching_head() {
        assert_pr_command_writes_work_event_pr_metadata(PrCommand::Ready { number: 3672 });
    }

    #[test]
    fn pr_metadata_ready_does_not_attach_a_foreign_pr() {
        assert_pr_command_writes_work_event_pr_metadata(PrCommand::Ready { number: 999 });
    }

    #[test]
    fn pr_metadata_ready_records_delivery_without_shared_current_assignment() {
        assert_pr_metadata_delivery(PrCommand::Ready { number: 3672 }, true, false, true);
    }

    #[test]
    fn pr_metadata_ready_rejects_foreign_pr_with_execution_binding() {
        assert_pr_metadata_delivery(PrCommand::Ready { number: 999 }, true, false, true);
    }

    #[test]
    fn pr_metadata_create_records_delivery_without_shared_current_assignment() {
        assert_pr_metadata_delivery(
            PrCommand::CreateBody {
                base: "develop".to_string(),
                head: None,
                title: "Delivery after Work finalization".to_string(),
                body: "Regression coverage".to_string(),
                labels: vec![],
                draft: false,
            },
            true,
            false,
            true,
        );
    }

    #[test]
    fn pr_metadata_create_targets_current_work_with_foreign_shared_projection() {
        assert_pr_metadata_target(
            PrCommand::CreateBody {
                base: "develop".to_string(),
                head: Some("work/issue-3640".to_string()),
                title: "Current work PR".to_string(),
                body: "Regression".to_string(),
                labels: vec![],
                draft: false,
            },
            true,
        );
    }

    #[test]
    fn pr_family_create_skips_workspace_pr_metadata_for_non_current_head() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _legacy = gwt_core::test_support::ScopedEnvOverride::unset(
            crate::autonomous_handoff::GWT_AUTONOMOUS_EXECUTION_ENV,
        );
        let home = tempfile::tempdir().expect("home");
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).expect("create repo");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        seed_non_ui_pr_repo(&repo);
        let mut env = crate::cli::TestEnv::new(home.path().join("cache"));
        env.repo_path = repo.clone();
        env.files.insert(
            "body.md".to_string(),
            "User Verification Result: confirmed\n".to_string(),
        );
        env.seed_created_pr(gwt_git::PrStatus {
            head_ref_name: String::new(),
            check_counts: None,
            number: 2540,
            title: "Other branch PR".to_string(),
            state: gwt_git::pr_status::PrState::Open,
            url: "https://github.com/akiojin/gwt/pull/2540".to_string(),
            created_at: Some("2026-05-07T08:30:00Z".parse().expect("created_at")),
            ci_status: "PENDING".to_string(),
            mergeable: "UNKNOWN".to_string(),
            merge_state_status: "UNKNOWN".to_string(),
            review_status: "REVIEW_REQUIRED".to_string(),
        });
        let mut projection =
            gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&repo);
        projection.git_details = Some(gwt_core::workspace_projection::GitDetails {
            branch: Some("work/20260507-0808".to_string()),
            worktree_path: Some(repo.clone()),
            base_branch: Some("origin/develop".to_string()),
            pr_number: None,
            pr_state: None,
            pr_url: None,
            pr_created_at: None,
            created_by_start_work: true,
            created_at: gwt_core::timestamp::UtcTimestamp::now(),
        });
        gwt_core::workspace_projection::save_workspace_projection(&repo, &projection)
            .expect("save projection");

        let mut out = String::new();
        let code = run(
            &mut env,
            PrCommand::Create {
                base: "develop".to_string(),
                head: Some("feature/other".to_string()),
                title: "Other branch PR".to_string(),
                file: "body.md".to_string(),
                labels: vec![],
                draft: false,
            },
            &mut out,
        )
        .expect("run pr create");

        assert_eq!(code, 0);
        assert!(out.contains("#2540 [OPEN] Other branch PR"));
        let projection = gwt_core::workspace_projection::load_workspace_projection(&repo)
            .expect("load projection")
            .expect("projection");
        let details = projection.git_details.expect("git details");
        assert_eq!(details.branch.as_deref(), Some("work/20260507-0808"));
        assert_eq!(details.pr_number, None);
        assert_eq!(details.pr_state, None);
        assert_eq!(details.pr_url, None);
        assert_eq!(details.pr_created_at, None);
    }

    fn init_fake_current_branch_repo(repo_path: &std::path::Path) {
        let init = gwt_core::process::hidden_command("git")
            .args(["init", "-b", "main"])
            .current_dir(repo_path)
            .status()
            .expect("git init");
        assert!(init.success());
        let remote = gwt_core::process::hidden_command("git")
            .args([
                "remote",
                "add",
                "origin",
                "https://github.com/akiojin/gwt.git",
            ])
            .current_dir(repo_path)
            .status()
            .expect("git remote add");
        assert!(remote.success());
        let checkout = gwt_core::process::hidden_command("git")
            .args(["checkout", "-b", "work/20260507-0808"])
            .current_dir(repo_path)
            .status()
            .expect("git checkout");
        assert!(checkout.success());
    }

    #[test]
    fn fetch_current_pr_via_gh_chooses_newest_pr_for_current_branch() {
        with_fake_gh("multi-pr-current", |repo_path| {
            init_fake_current_branch_repo(repo_path);

            let pr = fetch_current_pr_via_gh(repo_path)
                .expect("fetch current pr")
                .expect("current branch pr");

            assert_eq!(pr.number, 2538);
            assert_eq!(pr.title, "Newer PR");
            assert_eq!(
                pr.created_at.expect("created_at").to_rfc3339(),
                "2026-05-07T08:20:00+00:00"
            );
        });
    }

    #[test]
    fn fetch_current_pr_via_gh_ignores_same_branch_prs_from_other_repositories() {
        with_fake_gh("multi-pr-cross-fork-current", |repo_path| {
            init_fake_current_branch_repo(repo_path);

            let pr = fetch_current_pr_via_gh(repo_path)
                .expect("fetch current pr")
                .expect("current branch pr");

            assert_eq!(pr.number, 2538);
            assert_eq!(pr.title, "Current repo PR");
            assert_eq!(
                pr.created_at.expect("created_at").to_rfc3339(),
                "2026-05-07T08:20:00+00:00"
            );
        });
    }

    // -------------------------------------------------------------------
    // SPEC-1942 SC-025 follow-up: PR-family helper tests relocated from
    // cli.rs. Shared fake-gh harness lives in cli/test_support.rs.
    // -------------------------------------------------------------------

    use crate::cli::test_support::{sample_thread, with_fake_gh, with_fake_gh_capture};
    use crate::cli::{CliCommand, PrCreateCall};
    use std::io;

    /// `gh` prefers a remote named `upstream`. In a fork a PR number would then
    /// address the parent project's PR, and a comment would be posted there.
    #[test]
    fn gh_calls_name_the_projects_own_repository() {
        with_fake_gh_capture("no-current-pr", |repo_path, argv_file| {
            init_fake_current_branch_repo(repo_path);
            assert!(gwt_core::process::hidden_command("git")
                .args([
                    "remote",
                    "add",
                    "upstream",
                    "https://github.com/parent/gwt.git",
                ])
                .current_dir(repo_path)
                .status()
                .expect("git remote add")
                .success());
            let mut env = crate::cli::DefaultCliEnv::new("akiojin", "gwt", repo_path.into());

            env.comment_on_pr(12, "done").expect("comment");
            env.fetch_actions_run_log(90).expect("run log");
            assert!(env.fetch_current_pr().expect("current pr").is_none());

            let calls = std::fs::read_to_string(argv_file).expect("gh calls");
            for command in [
                r#"["pr", "comment""#,
                r#"["run", "view""#,
                r#"["pr", "list""#,
                r#"["pr", "view""#,
            ] {
                let call = calls
                    .lines()
                    .find(|line| line.starts_with(command))
                    .unwrap_or_else(|| panic!("{command} was not called: {calls}"));
                assert!(
                    call.contains(r#""--repo", "akiojin/gwt""#),
                    "gh was left to pick the repository: {call}"
                );
            }
        });
    }

    #[test]
    fn issue_3789_review_reply_targets_only_requested_thread() {
        with_fake_gh_capture("success", |repo_path, argv_file| {
            let mut env = crate::cli::DefaultCliEnv::new("akiojin", "gwt", repo_path.into());
            let CliCommand::Pr(command) = crate::cli::json_envelope::parse_operation(
                "pr.review_threads.reply_and_resolve",
                &serde_json::json!({"number":12,"thread_id":"thread-2","body":"Fixed target"}),
            )
            .expect("parse") else {
                panic!("PR command")
            };
            let mut out = String::new();
            assert_eq!(run(&mut env, command, &mut out).expect("reply"), 0);
            let calls = std::fs::read_to_string(argv_file).expect("gh calls");
            let mutations: Vec<_> = calls
                .lines()
                .filter(|line| {
                    line.contains("addPullRequestReviewThreadReply")
                        || line.contains("resolveReviewThread")
                })
                .collect();
            assert_eq!(mutations.len(), 2, "{calls}");
            assert!(
                mutations
                    .iter()
                    .all(|call| call.contains("threadId=thread-2")),
                "{calls}"
            );
            assert!(out.contains("resolved 1 review threads"), "{out}");
        });
    }

    #[test]
    fn issue_3789_review_reply_rejects_unknown_thread_without_mutation() {
        with_fake_gh_capture("success", |repo_path, argv_file| {
            let mut env = crate::cli::DefaultCliEnv::new("akiojin", "gwt", repo_path.into());
            let CliCommand::Pr(command) = crate::cli::json_envelope::parse_operation(
                "pr.review_threads.reply_and_resolve",
                &serde_json::json!({"number":12,"thread_id":"missing","body":"Fixed target"}),
            )
            .expect("parse") else {
                panic!("PR command")
            };
            let error = run(&mut env, command, &mut String::new()).expect_err("unknown thread");
            assert!(error.to_string().contains("missing"), "{error}");
            let calls = std::fs::read_to_string(argv_file).expect("gh calls");
            assert!(
                !calls.contains("addPullRequestReviewThreadReply"),
                "{calls}"
            );
            assert!(!calls.contains("resolveReviewThread"), "{calls}");
        });
    }

    #[test]
    fn issue_3789_review_reply_rejects_array_body_without_mutation() {
        with_fake_gh_capture("success", |_, argv_file| {
            let error = reply_and_resolve_pr_review_threads_via_gh(
                "akiojin",
                "gwt",
                12,
                r#"[{"threadId":"thread-2","body":"Fixed"}]"#,
                None,
            )
            .expect_err("array body must not be posted literally");
            assert!(error.to_string().contains("thread_id"), "{error}");
            assert!(!argv_file.exists(), "invalid input must not call gh");
        });
    }

    #[test]
    fn review_thread_reply_is_skipped_for_duplicate_body() {
        let mut thread = sample_thread();
        thread.comments.push(crate::cli::PrReviewThreadComment {
            id: "comment-1".to_string(),
            body: "Fixed in latest commit.".to_string(),
            created_at: "2026-04-10T00:00:00Z".to_string(),
            updated_at: "2026-04-10T00:00:00Z".to_string(),
            author: "reviewer".to_string(),
        });

        assert!(!should_reply_to_review_thread(
            &thread,
            "Fixed in latest commit."
        ));
        assert!(should_resolve_review_thread(&thread));
    }

    #[test]
    fn review_thread_reply_is_skipped_for_resolved_or_outdated_threads() {
        let mut resolved = sample_thread();
        resolved.is_resolved = true;
        assert!(!should_reply_to_review_thread(&resolved, "reply"));
        assert!(!should_resolve_review_thread(&resolved));

        let mut outdated = sample_thread();
        outdated.is_outdated = true;
        assert!(!should_reply_to_review_thread(&outdated, "reply"));
        assert!(should_resolve_review_thread(&outdated));
    }

    #[test]
    fn issue_5108_pr_checks_pending_details_override_green_rollup() {
        for mode in ["checks-pending", "checks-pending-fallback"] {
            with_fake_gh(mode, |repo_path| {
                let checks = fetch_pr_checks_via_gh("akiojin/gwt", repo_path, 12)
                    .expect("pending exit code is a successful checks read");
                assert_eq!(checks.ci_status, "PENDING");
                assert!(checks
                    .summary
                    .contains("CI: PENDING (5 unfinished, 3 required)"));
                assert_eq!(checks.merge_status, "BLOCKED");
                let data = serde_json::to_value(&checks).unwrap();
                assert_eq!(data["check_counts"]["in_progress"], 5);
                assert_eq!(data["check_counts"]["failure"], 1);
                assert_eq!(data["required_pending_count"], 3);
                assert_eq!(data["ci_status"], "PENDING");
                assert_eq!(data["merge_status"], "BLOCKED");
            });
        }
    }

    /// The real `gh pr checks` refuses a read that names an unknown field, so
    /// every read paid for a second process.
    #[test]
    fn pr_checks_are_read_with_one_gh_call() {
        crate::cli::test_support::with_fake_gh_capture("success", |repo_path, argv| {
            fetch_pr_checks_via_gh("akiojin/gwt", repo_path, 12).expect("checks");
            let log = std::fs::read_to_string(argv).unwrap();
            let reads = log
                .lines()
                .filter(|line| line.starts_with("[\"pr\", \"checks\""))
                .count();
            assert_eq!(reads, 1, "{log}");
        });
    }

    #[test]
    fn issue_5108_pr_checks_do_not_infer_unknown_required_membership() {
        with_fake_gh("checks-pending-partial-required", |repo_path| {
            let checks = fetch_pr_checks_via_gh("akiojin/gwt", repo_path, 12).unwrap();
            assert!(checks.summary.contains("CI: PENDING (1 unfinished)"));
            assert_eq!(checks.required_pending_count, None);
        });
    }

    #[test]
    fn issue_5108_pr_checks_preserve_github_merge_state() {
        for state in ["BLOCKED", "BEHIND", "UNSTABLE"] {
            with_fake_gh(&format!("checks-merge-{state}"), |repo_path| {
                let checks = fetch_pr_checks_via_gh("akiojin/gwt", repo_path, 12).unwrap();
                assert_eq!(checks.merge_status, state);
                assert!(checks.summary.contains(&format!("Merge: {state}")));
            });
        }
    }

    #[test]
    fn pr_checks_response_returns_error_when_gh_fails() {
        let err = parse_pr_checks_items_response("", "auth failed", false).unwrap_err();
        assert!(
            err.to_string().contains("gh pr checks: auth failed"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn a_pr_without_checks_has_none_and_does_not_fail() {
        let gh = "no checks reported on the 'work/issue-7' branch\n";
        let items = parse_pr_checks_items_response("", gh, false).unwrap();
        assert!(items.is_empty());
    }

    #[test]
    fn pr_checks_response_parses_success_payload() {
        let items = parse_pr_checks_items_response(
            r#"[{"name":"test","state":"COMPLETED","conclusion":"SUCCESS","detailsUrl":"https://example.com","startedAt":"2026-04-10T00:00:00Z","completedAt":"2026-04-10T00:01:00Z","workflow":"CI"}]"#,
            "",
            true,
        )
        .unwrap();

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "test");
        assert_eq!(items[0].conclusion, "SUCCESS");
    }

    #[test]
    fn gh_wrappers_parse_successful_responses() {
        with_fake_gh("success", |repo_path| {
            init_fake_current_branch_repo(repo_path);
            let linked = crate::cli::issue::fetch_linked_prs_via_gh(
                "akiojin",
                "gwt",
                gwt_github::IssueNumber(42),
            )
            .expect("linked");
            assert_eq!(linked.len(), 2);
            assert_eq!(linked[0].number, 12);
            assert_eq!(linked[1].state, "MERGED");

            let current = fetch_current_pr_via_gh(repo_path)
                .expect("current pr")
                .expect("current pr exists");
            assert_eq!(current.number, 12);
            assert_eq!(current.merge_state_status, "CLEAN");

            let created = create_pr_via_gh(
                "akiojin/gwt",
                repo_path,
                &PrCreateCall {
                    base: "develop".to_string(),
                    head: Some("feature/coverage".to_string()),
                    title: "Raise coverage".to_string(),
                    body: "Body".to_string(),
                    labels: vec!["coverage".to_string()],
                    draft: true,
                },
            )
            .expect("create pr");
            assert_eq!(created.number, 12);

            let edited = edit_pr_via_gh(
                "akiojin/gwt",
                repo_path,
                12,
                None,
                Some("Edited"),
                Some("Updated body"),
                &["tested".to_string()],
            )
            .expect("edit pr");
            assert_eq!(edited.number, 12);

            // Unknown labels must fail closed before any mutation: the REST
            // labels endpoint would otherwise silently auto-create the label,
            // unlike the old `gh pr edit --add-label` which rejected typos.
            let missing_label = edit_pr_via_gh(
                "akiojin/gwt",
                repo_path,
                12,
                None,
                Some("Edited"),
                None,
                &["no-such-label".to_string()],
            )
            .expect_err("unknown label must fail closed");
            assert!(
                missing_label.to_string().contains("no-such-label"),
                "unexpected error: {missing_label}"
            );

            let readied =
                mark_pr_ready_via_gh("akiojin/gwt", repo_path, 12).expect("mark pr ready");
            assert_eq!(readied.number, 12);

            let drafted =
                convert_pr_to_draft_via_gh("akiojin/gwt", repo_path, 12).expect("convert pr draft");
            assert_eq!(drafted.number, 12);

            comment_on_pr_via_gh("akiojin/gwt", repo_path, 12, "done").expect("comment");

            let reviews = fetch_pr_reviews_via_gh("akiojin", "gwt", 12).expect("reviews");
            assert_eq!(reviews.len(), 1);
            assert_eq!(reviews[0].author, "reviewer");

            let threads =
                fetch_pr_review_threads_via_gh("akiojin", "gwt", 12).expect("review threads");
            assert_eq!(threads.len(), 2);
            assert_eq!(threads[0].line, Some(10));

            let resolved =
                reply_and_resolve_pr_review_threads_via_gh("akiojin", "gwt", 12, "done", None)
                    .expect("reply and resolve");
            assert_eq!(resolved, 2);

            let checks = fetch_pr_checks_via_gh("akiojin/gwt", repo_path, 12).expect("checks");
            assert!(checks.summary.contains("PR #12"));
            assert_eq!(checks.checks.len(), 1);
            assert_eq!(checks.checks[0].conclusion, "pass");

            let run_log =
                crate::cli::actions::fetch_actions_run_log_via_gh("akiojin", "gwt", repo_path, 90)
                    .expect("run log");
            assert_eq!(run_log.trim(), "run log 90");

            let job_log =
                crate::cli::actions::fetch_actions_job_log_via_gh("akiojin", "gwt", repo_path, 91)
                    .expect("job log");
            assert_eq!(job_log, "job log 91");
        });
    }

    #[test]
    fn gh_wrappers_cover_none_fallback_and_zip_error_paths() {
        with_fake_gh("no-current-pr", |repo_path| {
            assert!(fetch_current_pr_via_gh(repo_path)
                .expect("current pr result")
                .is_none());
        });

        with_fake_gh("checks-fallback", |repo_path| {
            let checks = fetch_pr_checks_via_gh("akiojin/gwt", repo_path, 12).expect("checks");
            assert_eq!(checks.ci_status, "SUCCESS");
            assert_eq!(checks.required_pending_count, None);
            assert_eq!(checks.checks.len(), 1);
            assert_eq!(checks.checks[0].workflow, "coverage");
            assert_eq!(checks.checks[0].url, "https://example.test/checks/12");
        });

        with_fake_gh("behind", |repo_path| {
            init_fake_current_branch_repo(repo_path);
            let current = fetch_current_pr_via_gh(repo_path)
                .expect("current pr")
                .expect("current pr exists");
            assert_eq!(current.effective_merge_status(), "BEHIND");

            let checks = fetch_pr_checks_via_gh("akiojin/gwt", repo_path, 12).expect("checks");
            assert!(checks.summary.contains("Merge: BEHIND"));
            assert_eq!(checks.merge_status, "BEHIND");
        });

        with_fake_gh("job-log-zip", |repo_path| {
            let err =
                crate::cli::actions::fetch_actions_job_log_via_gh("akiojin", "gwt", repo_path, 91)
                    .expect_err("zip");
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
            assert!(err.to_string().contains("zip archive"));
        });
    }

    #[test]
    fn gh_wrappers_tolerate_resolve_failure_after_remote_state_changes() {
        with_fake_gh("resolve-fails-but-resolved", |_repo_path| {
            let resolved =
                reply_and_resolve_pr_review_threads_via_gh("akiojin", "gwt", 12, "done", None)
                    .expect("resolved after retry");
            assert_eq!(resolved, 2);
        });
    }

    // #5041: historical PR reads are observation, explicit delivery is mutation.
    fn with_merged_pr_work(
        test: impl FnOnce(&mut crate::cli::TestEnv, &std::path::Path, PrStatus),
    ) {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("home");
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).expect("create repo");
        assert!(gwt_core::process::hidden_command("git")
            .args(["init", "-b", "work/20260513-0500"])
            .current_dir(&repo)
            .status()
            .expect("init git")
            .success());
        crate::cli::trusted_store::init_git_repo_with_origin(&repo);
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut env = crate::cli::TestEnv::new(home.path().join("cache"));
        env.repo_path = repo.clone();
        let head = gwt_core::process::hidden_command("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&repo)
            .output()
            .expect("initial HEAD");
        let head = String::from_utf8(head.stdout).unwrap();
        seed_prepared_completion_pr(&mut env, &repo, head.trim());
        let mut pr = seeded_pr();
        pr.state = gwt_git::pr_status::PrState::Merged;
        env.seed_current_pr(Some(pr.clone()));

        let mut projection =
            gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&repo);
        projection.id = "wi-pr-merge-auto-done".to_string();
        projection.git_details = Some(gwt_core::workspace_projection::GitDetails {
            branch: Some("work/20260513-0500".to_string()),
            worktree_path: Some(repo.clone()),
            base_branch: Some("origin/develop".to_string()),
            pr_number: None,
            pr_state: None,
            pr_url: None,
            pr_created_at: None,
            created_by_start_work: true,
            created_at: gwt_core::timestamp::UtcTimestamp::now(),
        });
        gwt_core::workspace_projection::save_workspace_projection(&repo, &projection)
            .expect("save projection");

        let mut start = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Start,
            "wi-pr-merge-auto-done",
            gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 5, 13, 1, 0, 0).unwrap(),
        );
        start.title = Some("Auto-done PR work".to_string());
        start.status_category =
            Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Active);
        gwt_core::workspace_projection::record_workspace_work_event(&repo, start)
            .expect("seed start event");

        test(&mut env, &repo, pr);
    }

    fn commit_reopened_source(repo: &std::path::Path) {
        std::fs::write(repo.join("new-source.txt"), "reopened issue source\n").unwrap();
        for args in [
            vec!["add", "new-source.txt"],
            vec!["commit", "-qm", "fix: new source after reopening"],
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(repo)
                .status()
                .unwrap()
                .success());
        }
    }

    #[test]
    fn issue_5041_current_preserves_reopened_work_after_new_commit() {
        with_merged_pr_work(|env, repo, _pr| {
            commit_reopened_source(repo);
            let before_current =
                gwt_core::workspace_projection::load_workspace_projection(repo).unwrap();
            let before_works =
                gwt_core::workspace_projection::load_workspace_work_items(repo).unwrap();
            let mut out = String::new();
            assert_eq!(run(env, PrCommand::Current, &mut out).unwrap(), 0);
            assert!(out.contains("#7 [MERGED]"), "{out}");
            assert_eq!(
                gwt_core::workspace_projection::load_workspace_projection(repo).unwrap(),
                before_current
            );
            assert_eq!(
                gwt_core::workspace_projection::load_workspace_work_items(repo).unwrap(),
                before_works
            );
        });
    }

    #[test]
    fn issue_5041_merged_delivery_rejects_new_source() {
        with_merged_pr_work(|env, repo, pr| {
            let before = gwt_core::workspace_projection::load_workspace_work_items(repo).unwrap();
            std::fs::write(repo.join("new-source.txt"), "uncommitted source\n").unwrap();
            record_mutated_workspace_pr_metadata(env, &pr, None, None, false).unwrap();
            assert_eq!(
                gwt_core::workspace_projection::load_workspace_work_items(repo).unwrap(),
                before
            );
            commit_reopened_source(repo);
            record_mutated_workspace_pr_metadata(env, &pr, None, None, false).unwrap();
            assert_eq!(
                gwt_core::workspace_projection::load_workspace_work_items(repo).unwrap(),
                before
            );
        });
    }

    /// A Session without an execution binding hears about a busy Work lock too.
    #[test]
    fn unbound_pr_record_warns_when_the_work_items_lock_is_held() {
        with_merged_pr_work(|env, repo, pr| {
            let mut pr = pr.clone();
            pr.state = gwt_git::pr_status::PrState::Open;
            let works = gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(repo);
            let holder = gwt_core::operation_deadline::NamedFileLock::acquire(
                &works.with_extension("lock"),
                "pm.refresh",
            )
            .unwrap();
            PR_METADATA_RECORD_DEADLINE_OVERRIDE
                .with(|cell| cell.set(Some(std::time::Duration::from_millis(200))));
            crate::cli::operation_warnings::take();
            let recorded = record_mutated_workspace_pr_metadata(env, &pr, None, None, false);
            PR_METADATA_RECORD_DEADLINE_OVERRIDE.with(|cell| cell.set(None));
            holder.unlock().unwrap();
            recorded.unwrap();
            let warnings = crate::cli::operation_warnings::take();
            assert_eq!(warnings.len(), 1, "{warnings:?}");
            assert_eq!(warnings[0].code, WORK_PR_METADATA_RECORDING_SKIPPED);
            assert!(warnings[0].message.contains("pm.refresh"), "{warnings:?}");
        });
    }

    #[test]
    fn issue_5041_merged_delivery_requires_a_known_head() {
        with_merged_pr_work(|env, repo, pr| {
            env.completion_prs.clear();
            let before = gwt_core::workspace_projection::load_workspace_work_items(repo).unwrap();
            record_mutated_workspace_pr_metadata(env, &pr, None, None, false).unwrap();
            assert_eq!(
                gwt_core::workspace_projection::load_workspace_work_items(repo).unwrap(),
                before
            );
        });
    }

    #[test]
    fn issue_5041_matching_merged_delivery_marks_work_done() {
        with_merged_pr_work(|env, repo, pr| {
            record_mutated_workspace_pr_metadata(env, &pr, None, None, false).unwrap();
            let works = gwt_core::workspace_projection::load_workspace_work_items(repo)
                .unwrap()
                .unwrap();
            let work = works
                .work_items
                .iter()
                .find(|work| work.id == "wi-pr-merge-auto-done")
                .unwrap();
            assert_eq!(
                work.status_category,
                gwt_core::workspace_projection::WorkspaceStatusCategory::Done
            );
            let current = gwt_core::workspace_projection::load_workspace_projection(repo)
                .unwrap()
                .unwrap();
            assert_eq!(
                current.git_details.unwrap().pr_state.as_deref(),
                Some("MERGED")
            );
        });
    }

    #[test]
    fn issue_5041_bound_merged_delivery_marks_work_done() {
        with_merged_pr_work(|env, repo, pr| {
            let session_id = "merged-delivery-session";
            let identity = initialize_pr_generation_authority(repo, session_id);
            persist_pr_generation_session(repo, session_id, identity);
            seed_pr_generation_work(repo, session_id);
            let _session = gwt_core::test_support::ScopedEnvOverride::set(
                gwt_agent::GWT_SESSION_ID_ENV,
                session_id,
            );
            let session = gwt_agent::Session::load(
                &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
            )
            .unwrap();
            let binding = session.execution_binding.as_ref().unwrap();
            record_mutated_workspace_pr_metadata(env, &pr, Some(binding), None, false).unwrap();
            let works = gwt_core::workspace_projection::load_workspace_work_items(repo)
                .unwrap()
                .unwrap();
            let work = works
                .work_items
                .iter()
                .find(|work| work.id == "generation-delivery-work")
                .unwrap();
            assert_eq!(
                work.status_category,
                gwt_core::workspace_projection::WorkspaceStatusCategory::Done
            );
        });
    }

    #[test]
    fn issue_7345_editing_merged_pr_refreshes_done_work_without_tracked_events() {
        use gwt_core::workspace_projection::{
            emit_workspace_done_event_if_absent, load_workspace_work_items,
            read_machine_local_workspace_work_events_from_path_read_only, WorkEventKind,
            WorkspaceStatusCategory,
        };

        with_merged_pr_work(|env, repo, pr| {
            let session_id = "merged-edit-session";
            let identity = initialize_pr_generation_authority(repo, session_id);
            persist_pr_generation_session(repo, session_id, identity);
            seed_pr_generation_work(repo, session_id);
            let _session = gwt_core::test_support::ScopedEnvOverride::set(
                gwt_agent::GWT_SESSION_ID_ENV,
                session_id,
            );
            let session = gwt_agent::Session::load(
                &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
            )
            .unwrap();
            let mut open_pr = pr.clone();
            open_pr.state = gwt_git::pr_status::PrState::Open;
            record_mutated_workspace_pr_metadata(
                env,
                &open_pr,
                session.execution_binding.as_ref(),
                None,
                false,
            )
            .unwrap();
            let work_id = "generation-delivery-work";
            assert!(emit_workspace_done_event_if_absent(
                repo,
                work_id,
                gwt_core::timestamp::UtcTimestamp::now(),
            )
            .unwrap());
            let tracked_status = || {
                let output = gwt_core::process::hidden_command("git")
                    .args([
                        "status",
                        "--porcelain",
                        "--untracked-files=all",
                        "--",
                        ".gwt/work/events",
                    ])
                    .current_dir(repo)
                    .output()
                    .unwrap();
                assert!(output.status.success());
                String::from_utf8(output.stdout).unwrap()
            };
            let before = tracked_status();
            env.seed_pr(pr.number, pr);
            seed_readable_pr_body(env);
            let mut out = String::new();
            assert_eq!(
                run(
                    env,
                    PrCommand::EditBody {
                        number: 7,
                        base: None,
                        title: None,
                        body: Some(s("Updated rollback instructions")),
                        add_labels: vec![],
                    },
                    &mut out,
                )
                .unwrap(),
                0,
                "{out}"
            );
            assert_eq!(env.pr_edit_call_log.len(), 1);
            assert_eq!(
                tracked_status(),
                before,
                "the edit must not add a Work shard"
            );
            let works = load_workspace_work_items(repo).unwrap().unwrap();
            let work = works
                .work_items
                .iter()
                .find(|work| work.id == work_id)
                .unwrap();
            assert_eq!(work.status_category, WorkspaceStatusCategory::Done);
            assert_eq!(
                work.execution_containers[0].pr_state.as_deref(),
                Some("MERGED")
            );
            let local_events = read_machine_local_workspace_work_events_from_path_read_only(
                &gwt_core::paths::gwt_workspace_work_events_closed_path_for_repo_path(repo),
            )
            .unwrap();
            assert!(
                local_events.iter().any(|event| {
                    event.work_item_id == work_id && event.kind == WorkEventKind::Pr
                }),
                "the merge refresh must survive a projection rebuild"
            );
        });
    }

    #[test]
    fn pr_metadata_current_rejects_same_branch_in_different_worktree() {
        assert_pr_metadata_current_rejects_unproven_work(false, false);
    }

    #[test]
    fn pr_metadata_current_rejects_two_works_with_matching_container() {
        assert_pr_metadata_current_rejects_unproven_work(true, true);
    }

    #[test]
    fn pr_metadata_current_rejects_cross_current_without_session_authority() {
        assert_pr_metadata_current_rejects_unproven_work(false, true);
    }

    fn assert_pr_metadata_current_rejects_unproven_work(ambiguous: bool, matching_path: bool) {
        use gwt_core::workspace_projection::{
            load_workspace_projection, load_workspace_work_items, record_workspace_work_event,
            save_workspace_projection, GitDetails, WorkEvent, WorkEventKind,
            WorkspaceExecutionContainerRef, WorkspaceProjection, WorkspaceStatusCategory,
        };

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("home");
        let repo = home.path().join("repo");
        let other_worktree = home.path().join("other-worktree");
        std::fs::create_dir_all(&repo).expect("create repo");
        let repo = std::fs::canonicalize(repo).expect("canonical repo fixture");
        std::fs::create_dir_all(&other_worktree).expect("create different canonical path");
        assert!(gwt_core::process::hidden_command("git")
            .args(["init", "-b", "work/issue-3697"])
            .current_dir(&repo)
            .status()
            .expect("initialize branch")
            .success());
        // Match the transaction's Git-resolved root representation on Windows;
        // canonicalize alone uses a verbatim path that Git does not return.
        let repo = gwt_core::paths::resolve_current_worktree_root(&repo);
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut env = crate::cli::TestEnv::new(home.path().join("cache"));
        env.repo_path = repo.clone();
        env.seed_current_pr(Some(gwt_git::PrStatus {
            check_counts: None,
            number: 4186,
            title: "Current branch PR".to_string(),
            state: gwt_git::pr_status::PrState::Open,
            url: "https://github.com/akiojin/gwt/pull/4186".to_string(),
            head_ref_name: String::new(),
            created_at: None,
            ci_status: "PENDING".to_string(),
            mergeable: "UNKNOWN".to_string(),
            merge_state_status: "UNKNOWN".to_string(),
            review_status: "REVIEW_REQUIRED".to_string(),
        }));

        // The producer resolves the project state root through
        // `resolve_current_worktree_root`, so the transaction rewrites
        // `project_root` into git's own spelling (`C:/...` on Windows) even
        // when nothing else changes. Seed the fixture with the same resolver
        // so the whole-struct comparison below stays a PR-metadata assertion
        // instead of a path-spelling one.
        let project_state_root = gwt_core::paths::resolve_current_worktree_root(&repo);
        let mut current = WorkspaceProjection::default_for_project(&project_state_root);
        current.id = "foreign-current".to_string();
        current.git_details = Some(GitDetails {
            branch: Some("work/foreign-current".to_string()),
            worktree_path: Some(other_worktree.clone()),
            base_branch: None,
            pr_number: Some(3200),
            pr_url: Some("https://github.com/akiojin/gwt/pull/3200".to_string()),
            pr_state: Some("OPEN".to_string()),
            pr_created_at: None,
            created_by_start_work: true,
            created_at: gwt_core::timestamp::UtcTimestamp::now(),
        });
        save_workspace_projection(&repo, &current).expect("save foreign current");
        let work_ids: &[&str] = if ambiguous {
            &["matching-work-one", "matching-work-two"]
        } else {
            &["same-branch-foreign-worktree"]
        };
        for id in work_ids {
            let mut start = WorkEvent::new(
                WorkEventKind::Start,
                *id,
                gwt_core::timestamp::UtcTimestamp::now(),
            );
            start.status_category = Some(WorkspaceStatusCategory::Active);
            start.execution_container = Some(WorkspaceExecutionContainerRef {
                branch: Some("work/issue-3697".to_string()),
                worktree_path: Some(if matching_path {
                    repo.clone()
                } else {
                    other_worktree.clone()
                }),
                pr_number: None,
                pr_url: None,
                pr_state: None,
            });
            if !matching_path {
                // This foreign-container history predates portable shard writes.
                // Replay its immutable bytes instead of asking the new writer
                // to create a shard outside the owning root.
                let shard = gwt_core::paths::gwt_repo_local_work_event_shard_path(&repo, &start.id);
                std::fs::create_dir_all(shard.parent().unwrap()).unwrap();
                let mut bytes = serde_json::to_vec(&start).unwrap();
                bytes.push(b'\n');
                std::fs::write(shard, bytes).unwrap();
            }
            record_workspace_work_event(&repo, start).expect("seed candidate Work");
        }
        let before_current = load_workspace_projection(&repo).expect("snapshot current");
        let before_works = load_workspace_work_items(&repo).expect("snapshot Works");

        let mut out = String::new();
        assert_eq!(
            run(&mut env, PrCommand::Current, &mut out).expect("read current PR"),
            0,
            "{out}"
        );
        assert_eq!(
            load_workspace_projection(&repo).expect("reload current"),
            before_current,
            "foreign shared current must remain unchanged"
        );
        assert_eq!(
            load_workspace_work_items(&repo).expect("reload Works"),
            before_works,
            "unproven Work targets must receive neither PR metadata nor a PR event"
        );
    }
}
