//! `cli::env` family of CLI runtime environments (SPEC-1942 SC-027 split).
//!
//! - `mod.rs` (this file): public [`CliEnv`] trait, helper types
//!   ([`InternalCommandOutput`] / [`InternalCommandCall`] / [`ClientRef`]),
//!   and the global [`dispatch`] entry point.
//! - `default.rs`: production [`default::DefaultCliEnv`] +
//!   [`default::LazyIssueClient`].
//! - `test_env.rs`: in-memory [`test_env::TestEnv`] used by `cli` family
//!   tests.
//! - `tests.rs`: env integration tests (`#[cfg(test)]`).

mod default;
mod stdout_capture;
mod test_env;
#[cfg(test)]
mod tests;

pub use default::DefaultCliEnv;
#[cfg(test)]
pub use default::{IssueClientFactory, LazyIssueClient};
pub(crate) use stdout_capture::StdoutCaptureEnv;
pub use test_env::{TargetIssueCreateCall, TestEnv};

use std::{
    io::{self},
    path::PathBuf,
};

use gwt_git::PrStatus;
use gwt_github::{client::IssueClient, IssueNumber, IssueSnapshot, SpecListFilter};

use super::{
    parse_actions_args, parse_board_args, parse_discussion_args, parse_hook_args, parse_issue_args,
    parse_memory_args, parse_pane_args, parse_pr_args, run, CliParseError, LinkedPrSummary,
    PrChecksSummary, PrReview, PrReviewThread,
};

/// High-level runtime environment for the CLI. Kept as a trait so tests can
/// inject a fake `IssueClient` (see `gwt-github`'s
/// `client::fake::FakeIssueClient`) instead of spinning up real HTTP.
pub trait CliEnv {
    type Client: IssueClient;
    fn client(&self) -> &Self::Client;
    fn cache_root(&self) -> PathBuf;
    fn repo_path(&self) -> &std::path::Path;
    /// Owner and name of the GitHub repository [`Self::client`] talks to.
    fn client_repository(&self) -> Option<(String, String)> {
        crate::scheduler_worker::github_remote_owner_and_repo(self.repo_path()).ok()
    }
    /// Issue #7707: the Session writing the next GitHub body. Test envs leave
    /// this empty unless a test injects a writer. Production reads the ambient
    /// Session.
    fn github_writer(&self) -> Option<crate::session_launch::GithubWriter> {
        None
    }
    fn deliver_feedback(
        &mut self,
        record: &gwt_core::feedback::PublicFeedback,
    ) -> Result<u64, gwt_github::client::OwnerMutationError> {
        use gwt_github::client::{http::HttpIssueClient, OwnerMutationError, ResolutionDeadline};
        let deadline = ResolutionDeadline::new(
            std::time::Duration::from_secs(5),
            std::time::Duration::from_secs(120),
        );
        let client =
            HttpIssueClient::from_owner_environment_with_deadline("akiojin", "gwt", &deadline)
                .map_err(OwnerMutationError::PreSubmit)?;
        super::feedback::send_to_upstream_with_deadline(&client, record, &deadline)
    }
    fn spawn_feedback_worker(&mut self, id: &str) -> io::Result<()> {
        super::feedback::spawn_worker(self.repo_path(), id)
    }
    fn deliver_auto_feedback(
        &mut self,
        snapshot: &gwt_core::feedback::auto_report::SafeAutoSnapshot,
    ) -> Result<u64, gwt_core::feedback::auto_report::AutoReason> {
        use gwt_core::feedback::auto_report::AutoReason;
        use gwt_github::client::{http::HttpIssueClient, ResolutionDeadline};
        let deadline = ResolutionDeadline::new(
            std::time::Duration::from_secs(5),
            std::time::Duration::from_secs(120),
        );
        // Never invoke gh/keyring: even a hidden auth token command can open
        // an OS credential-store unlock dialog. Missing credentials fail closed.
        let client = HttpIssueClient::from_noninteractive_env("akiojin", "gwt")
            .map_err(|_| AutoReason::AuthUnavailable)?;
        super::feedback::send_auto_to_upstream_with_deadline(
            &client,
            snapshot,
            self.repo_path(),
            &deadline,
        )
    }
    fn stdout(&mut self) -> &mut dyn io::Write;
    fn stderr(&mut self) -> &mut dyn io::Write;
    fn read_stdin(&mut self) -> io::Result<String>;
    fn read_file(&self, path: &str) -> io::Result<String>;
    fn create_issue_in_repo(
        &mut self,
        owner: &str,
        repo: &str,
        title: &str,
        body: &str,
        labels: &[String],
    ) -> io::Result<IssueSnapshot>;
    fn fetch_linked_prs(&mut self, number: IssueNumber) -> io::Result<Vec<LinkedPrSummary>>;
    fn fetch_current_pr(&mut self) -> io::Result<Option<PrStatus>>;
    fn fetch_completion_pr_candidates(
        &mut self,
        number: Option<u64>,
    ) -> io::Result<Vec<super::CompletionPrCandidate>>;
    fn fetch_completion_pr(
        &mut self,
        number: u64,
    ) -> io::Result<gwt_git::pr_status::PrCompletionSnapshot>;
    /// Whether this PR merged `reviewed_sha` with every required check passed.
    /// The error names what is missing.
    fn merged_required_ci_passed(&mut self, number: u64, reviewed_sha: &str) -> Result<(), String>;
    /// Fresh evidence pinned to this project's canonical GitHub repository.
    fn fetch_auto_merge_pr(
        &mut self,
        number: u64,
    ) -> io::Result<gwt_git::pr_status::PrCompletionSnapshot>;
    /// What the commit `head` hides from a review. `base` is a branch or a
    /// commit of this project's repository.
    fn hidden_in_change(
        &mut self,
        base: &str,
        head: &str,
    ) -> io::Result<gwt_core::hidden_text::HiddenInChange>;
    /// The branch of an open pull request, and what it hides from a review.
    fn hidden_in_pr(
        &mut self,
        number: u64,
    ) -> io::Result<(String, gwt_core::hidden_text::HiddenInChange)>;
    /// Arm GitHub auto-merge for an already authorized and reviewed head.
    fn enable_pr_auto_merge(
        &mut self,
        number: u64,
        reviewed_head_sha: &str,
    ) -> io::Result<serde_json::Value>;
    fn list_open_prs(
        &mut self,
        options: &gwt_git::PrInventoryOptions,
    ) -> io::Result<gwt_git::PrInventoryRead>;
    /// Issue #3891 AC-3: raw `gh api rate_limit` payload (a free endpoint).
    fn probe_github_rate_limit(&mut self) -> io::Result<String>;
    fn create_pr(
        &mut self,
        base: &str,
        head: Option<&str>,
        title: &str,
        body: &str,
        labels: &[String],
        draft: bool,
    ) -> io::Result<PrStatus>;
    /// Canonical remote observations; never accepts caller-supplied CI results.
    fn fetch_ci_delivery_snapshot(
        &mut self,
        _base: &str,
        _head: &str,
    ) -> io::Result<crate::cli::pr::ci_delivery::CiSnapshot> {
        Err(io::Error::other(
            "canonical GitHub CI reader is unavailable",
        ))
    }
    fn compare_pr_head(
        &mut self,
        base: &str,
        head: Option<&str>,
        verified: Option<&str>,
    ) -> io::Result<Option<crate::cli::pr::head_check::HeadCheck>>;
    /// Read the same remote comparison without Ready mutation admission.
    fn inspect_pr_head(
        &mut self,
        base: &str,
        head: Option<&str>,
        verified: &str,
    ) -> io::Result<Option<crate::cli::pr::head_check::HeadCheck>>;
    fn fetch_pr_head_sha(&mut self, number: u64) -> io::Result<Option<String>>;
    /// The head comparison of `pr.view` in one request.
    fn fetch_pr_head(&mut self, number: u64) -> io::Result<crate::cli::pr::PrHeadRead>;
    fn edit_pr(
        &mut self,
        number: u64,
        base: Option<&str>,
        title: Option<&str>,
        body: Option<&str>,
        add_labels: &[String],
    ) -> io::Result<PrStatus>;
    fn close_pr(&mut self, number: u64, comment: Option<&str>) -> io::Result<PrStatus>;
    fn fetch_pr(&mut self, number: u64) -> io::Result<PrStatus>;
    fn fetch_pr_quarantine_context(
        &mut self,
        number: u64,
    ) -> io::Result<crate::cli::pr::PrQuarantineContext>;
    fn mark_pr_ready(&mut self, number: u64) -> io::Result<PrStatus>;
    fn convert_pr_to_draft(&mut self, number: u64) -> io::Result<PrStatus>;
    /// SPEC #3835 AC-15: merge the base branch into the PR head. A conflict is
    /// a `Conflicted` outcome, not an error — the PM has to tell "GitHub
    /// refused because it would conflict" apart from "the call broke".
    fn update_pr_branch(
        &mut self,
        number: u64,
    ) -> io::Result<crate::cli::pr::types::PrUpdateBranchResult>;
    fn comment_on_pr(&mut self, number: u64, body: &str) -> io::Result<()>;
    fn fetch_pr_reviews(&mut self, number: u64) -> io::Result<Vec<PrReview>>;
    fn fetch_pr_review_threads(&mut self, number: u64) -> io::Result<Vec<PrReviewThread>>;
    fn reply_and_resolve_pr_review_threads(
        &mut self,
        number: u64,
        body: &str,
        thread_id: Option<&str>,
    ) -> io::Result<usize>;
    fn fetch_pr_checks(&mut self, number: u64) -> io::Result<PrChecksSummary>;
    fn fetch_actions_run_log(&mut self, run_id: u64) -> io::Result<String>;
    fn fetch_actions_job_log(&mut self, job_id: u64) -> io::Result<String>;
    /// Issue #3515: re-run a failed run or job. Returns the outcome line.
    fn rerun_actions(&mut self, target: crate::cli::ActionsRerunTarget) -> io::Result<String>;
    fn dispatch_actions(&mut self, call: crate::cli::ActionsDispatchCall) -> io::Result<String>;
    fn actions_diagnostic(
        &mut self,
        command: super::actions::DiagnosticCommand,
    ) -> io::Result<serde_json::Value> {
        super::actions::diagnostic::execute(self, command)
    }
    fn diagnostic_workflow_context(&mut self) -> io::Result<serde_json::Value> {
        Err(super::actions::diagnostic::unavailable())
    }
    fn diagnostic_run_snapshot(&mut self, _run_id: u64) -> io::Result<serde_json::Value> {
        Err(super::actions::diagnostic::unavailable())
    }
    fn diagnostic_artifact(&mut self, _run_id: u64, _artifact_id: u64) -> io::Result<Vec<u8>> {
        Err(super::actions::diagnostic::unavailable())
    }
    fn dispatch_diagnostic_workflow(
        &mut self,
        _git_ref: &str,
        _inputs: &serde_json::Map<String, serde_json::Value>,
    ) -> io::Result<gwt_github::client::http::DiagnosticDispatchAck> {
        Err(super::actions::diagnostic::unavailable())
    }
    fn github_repository(&self) -> io::Result<(String, String)>;
    fn release_policy_context(&mut self) -> io::Result<crate::cli::ReleasePolicyContext> {
        super::actions::release_policy::context(self.repo_path())
    }
    /// Issue #8617: `Ok` only when repository administration runs under a PM
    /// GitHub App identity that no other Session can obtain. No such identity
    /// exists yet, so production refuses. The change that opens this route also
    /// confirms, before each write, that an added check is really published,
    /// that a stronger rule leaves automatic delivery working, and that
    /// a security feature is free for this repository.
    fn require_isolated_administration(&self) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the PM may carry this out only through a PM-only GitHub App identity, which is not set up",
        ))
    }
    fn pm_settings_snapshot(
        &mut self,
        operation: &str,
        params: &serde_json::Value,
    ) -> io::Result<serde_json::Value>;
    fn pm_settings_mutate(
        &mut self,
        operation: &str,
        params: &serde_json::Value,
        before: &serde_json::Value,
    ) -> io::Result<serde_json::Value>;
    fn create_github_discussion(
        &mut self,
        category: &str,
        title: &str,
        body: &str,
    ) -> io::Result<gwt_github::client::http::CreatedDiscussion>;
    fn required_status_checks(&mut self, branch: &str) -> io::Result<serde_json::Value>;
    fn update_required_status_checks(
        &mut self,
        branch: &str,
        settings: &serde_json::Value,
    ) -> io::Result<serde_json::Value>;
    /// Issue #4188: cancel an active run in the current repository.
    fn cancel_actions(&mut self, run_id: u64) -> io::Result<String>;
    /// Issue #4188: list queued runs, including runs without jobs.
    fn fetch_queued_actions(&mut self) -> io::Result<String>;
    fn run_internal_command(
        &mut self,
        args: &[String],
        stdin: &str,
    ) -> io::Result<InternalCommandOutput>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InternalCommandOutput {
    pub status: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InternalCommandCall {
    pub args: Vec<String>,
    pub stdin: String,
}

// ---------------------------------------------------------------------------
// ClientRef: a borrow wrapper that still implements IssueClient
// ---------------------------------------------------------------------------

pub struct ClientRef<'a, C: IssueClient> {
    pub(crate) inner: &'a C,
}

impl<'a, C: IssueClient> IssueClient for ClientRef<'a, C> {
    fn fetch_label_assignment(
        &self,
        number: IssueNumber,
        label: &str,
    ) -> Result<Option<gwt_github::client::LabelAssignment>, gwt_github::client::ApiError> {
        self.inner.fetch_label_assignment(number, label)
    }

    fn fetch(
        &self,
        number: IssueNumber,
        since: Option<&gwt_github::client::UpdatedAt>,
    ) -> Result<gwt_github::client::FetchResult, gwt_github::client::ApiError> {
        self.inner.fetch(number, since)
    }
    fn fetch_for_staged_cleanup(
        &self,
        number: IssueNumber,
    ) -> Result<IssueSnapshot, gwt_github::client::ApiError> {
        self.inner.fetch_for_staged_cleanup(number)
    }

    fn patch_body(
        &self,
        number: IssueNumber,
        new_body: &str,
    ) -> Result<gwt_github::client::IssueSnapshot, gwt_github::client::ApiError> {
        self.inner.patch_body(number, new_body)
    }
    fn patch_title(
        &self,
        number: IssueNumber,
        new_title: &str,
    ) -> Result<gwt_github::client::IssueSnapshot, gwt_github::client::ApiError> {
        self.inner.patch_title(number, new_title)
    }
    fn patch_issue_fields(
        &self,
        number: IssueNumber,
        fields: &gwt_github::client::IssueFieldsPatch,
    ) -> Result<gwt_github::client::IssueSnapshot, gwt_github::client::ApiError> {
        self.inner.patch_issue_fields(number, fields)
    }
    fn patch_comment(
        &self,
        comment_id: gwt_github::client::CommentId,
        new_body: &str,
    ) -> Result<gwt_github::client::CommentSnapshot, gwt_github::client::ApiError> {
        self.inner.patch_comment(comment_id, new_body)
    }
    fn create_comment(
        &self,
        number: IssueNumber,
        body: &str,
    ) -> Result<gwt_github::client::CommentSnapshot, gwt_github::client::ApiError> {
        self.inner.create_comment(number, body)
    }
    fn delete_comment(
        &self,
        comment_id: gwt_github::client::CommentId,
    ) -> Result<(), gwt_github::client::ApiError> {
        self.inner.delete_comment(comment_id)
    }
    fn create_issue(
        &self,
        title: &str,
        body: &str,
        labels: &[String],
    ) -> Result<gwt_github::client::IssueSnapshot, gwt_github::client::ApiError> {
        self.inner.create_issue(title, body, labels)
    }
    fn set_labels(
        &self,
        number: IssueNumber,
        labels: &[String],
    ) -> Result<gwt_github::client::IssueSnapshot, gwt_github::client::ApiError> {
        self.inner.set_labels(number, labels)
    }
    fn set_state(
        &self,
        number: IssueNumber,
        state: gwt_github::client::IssueState,
        reason: Option<gwt_github::client::IssueCloseReason>,
    ) -> Result<gwt_github::client::IssueSnapshot, gwt_github::client::ApiError> {
        self.inner.set_state(number, state, reason)
    }
    fn add_labels_mutation(
        &self,
        number: IssueNumber,
        labels: &[String],
    ) -> gwt_github::client::OwnerMutationResult<()> {
        self.inner.add_labels_mutation(number, labels)
    }
    fn remove_label_mutation(
        &self,
        number: IssueNumber,
        label: &str,
    ) -> gwt_github::client::OwnerMutationResult<()> {
        self.inner.remove_label_mutation(number, label)
    }
    fn list_spec_issues(
        &self,
        filter: &SpecListFilter,
    ) -> Result<Vec<gwt_github::client::SpecSummary>, gwt_github::client::ApiError> {
        self.inner.list_spec_issues(filter)
    }

    fn list_themes(
        &self,
    ) -> Result<gwt_github::client::ThemeListing, gwt_github::client::ApiError> {
        self.inner.list_themes()
    }

    fn fetch_issue_placement(
        &self,
        number: IssueNumber,
    ) -> Result<gwt_github::client::IssuePlacement, gwt_github::client::ApiError> {
        self.inner.fetch_issue_placement(number)
    }

    fn add_sub_issue(
        &self,
        parent: IssueNumber,
        issue: IssueNumber,
        replace_parent: bool,
    ) -> Result<(), gwt_github::client::ApiError> {
        self.inner.add_sub_issue(parent, issue, replace_parent)
    }

    fn list_open_sub_issues(
        &self,
        parent: IssueNumber,
    ) -> Result<Vec<IssueNumber>, gwt_github::client::ApiError> {
        self.inner.list_open_sub_issues(parent)
    }

    fn remove_sub_issue(
        &self,
        parent: IssueNumber,
        issue: IssueNumber,
    ) -> Result<(), gwt_github::client::ApiError> {
        self.inner.remove_sub_issue(parent, issue)
    }

    fn list_recent_open_issues(
        &self,
    ) -> Result<Vec<gwt_github::client::IssueSnapshot>, gwt_github::client::ApiError> {
        self.inner.list_recent_open_issues()
    }
}

// ---------------------------------------------------------------------------
// DefaultCliEnv: production runtime wiring
// ---------------------------------------------------------------------------

/// Derive the user-facing program name for CLI error prefixes from `args[0]`.
///
/// Returns the basename without extension (so a full path like
/// `/Applications/GWT.app/Contents/MacOS/gwtd` and a Windows `gwtd.exe` both
/// resolve to `gwtd`). Falls back to `"gwt"` when `args[0]` is missing or has
/// no usable file stem.
fn program_name(args: &[String]) -> &str {
    args.first()
        .map(String::as_str)
        .and_then(|raw| {
            std::path::Path::new(raw)
                .file_stem()
                .and_then(|stem| stem.to_str())
        })
        .filter(|name| !name.is_empty())
        .unwrap_or("gwt")
}

pub fn dispatch<E: CliEnv>(env: &mut E, args: &[String]) -> i32 {
    // args[0] is the program name. args[1] is the top-level verb we already
    // matched in `should_dispatch_cli`.
    // Issue #3080: `gwt` and `gwtd` share this dispatcher, so the error prefix
    // must reflect the actually-invoked binary (derived from args[0]'s
    // basename) rather than a hardcoded "gwt"; otherwise `gwtd` errors read as
    // `gwt ...` and mislead users into thinking the wrong binary was used.
    let prog = program_name(args);
    let top_verb = args.get(1).map(String::as_str).unwrap_or("");
    let rest: Vec<String> = args.iter().skip(2).cloned().collect();

    if top_verb.is_empty() {
        return super::json_envelope::dispatch(env, prog);
    }
    if top_verb == "__internal" {
        if let Some(code) = crate::github_apps::worker::dispatch(env, &rest) {
            return code;
        }
    }

    let parse_result = match top_verb {
        "issue" => parse_issue_args(&rest),
        "pr" => parse_pr_args(&rest),
        "actions" => parse_actions_args(&rest),
        "board" => parse_board_args(&rest),
        "index" => super::parse_index_args(&rest),
        "diagnostics" => super::parse_diagnostics_args(&rest),
        "memory" | "lessons" => parse_memory_args(&rest),
        "discussion" => parse_discussion_args(&rest),
        "hook" => parse_hook_args(&rest),
        "discuss" => super::parse_discuss_args(&rest),
        "plan" => super::parse_plan_args(&rest),
        "build" => super::parse_build_args(&rest),
        "register" => super::register::parse_args(&rest),
        "daemon" => super::parse_daemon_args(&rest),
        "workspace" => super::parse_workspace_args(&rest),
        "pane" => parse_pane_args(&rest),
        "open" => super::open::parse_args(&rest),
        "search" => super::search::parse_args(&rest),
        "update" => {
            let mode = if rest.iter().any(|a| a == "--check") {
                super::UpdateCommand::CheckOnly
            } else {
                super::UpdateCommand::Apply
            };
            Ok(super::CliCommand::Update(mode))
        }
        "__internal" => match rest.first().map(String::as_str) {
            Some("apply-update") => Ok(super::CliCommand::Update(
                super::UpdateCommand::InternalApply {
                    rest: rest[1..].to_vec(),
                },
            )),
            Some("run-installer") => Ok(super::CliCommand::Update(
                super::UpdateCommand::InternalRunInstaller {
                    rest: rest[1..].to_vec(),
                },
            )),
            Some("daemon-hook") => parse_hook_args(&rest[1..]).map(|cmd| match cmd {
                super::CliCommand::Hook(super::HookCommand::Run { name, rest }) => {
                    super::CliCommand::Hook(super::HookCommand::InternalDaemon { name, rest })
                }
                _ => unreachable!("parse_hook_args must return CliCommand::Hook(Run {{..}})"),
            }),
            other => Err(CliParseError::UnknownSubcommand(format!(
                "__internal {}",
                other.unwrap_or("")
            ))),
        },
        _ => Err(CliParseError::UnknownSubcommand(top_verb.to_string())),
    };

    match parse_result {
        Ok(cmd) => match run(env, cmd) {
            Ok(code) => code,
            Err(e) => {
                let _ = writeln!(env.stderr(), "{prog} {top_verb}: {e}");
                1
            }
        },
        Err(e) => {
            let _ = writeln!(env.stderr(), "{prog} {top_verb}: {e}");
            2
        }
    }
}
