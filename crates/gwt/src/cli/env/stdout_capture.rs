use std::io;

use gwt_git::PrStatus;
use gwt_github::{IssueNumber, IssueSnapshot};

use super::{CliEnv, InternalCommandOutput};
use crate::cli::{LinkedPrSummary, PrChecksSummary, PrReview, PrReviewThread};

pub(crate) struct StdoutCaptureEnv<'a, E: CliEnv> {
    pub(crate) inner: &'a mut E,
    pub(crate) stdout: &'a mut dyn io::Write,
}

impl<E: CliEnv> CliEnv for StdoutCaptureEnv<'_, E> {
    type Client = E::Client;

    fn github_writer(&self) -> Option<crate::session_launch::GithubWriter> {
        self.inner.github_writer()
    }

    fn github_repository(&self) -> io::Result<(String, String)> {
        self.inner.github_repository()
    }
    fn release_policy_context(&mut self) -> io::Result<crate::cli::ReleasePolicyContext> {
        self.inner.release_policy_context()
    }
    fn diagnostic_workflow_context(&mut self) -> io::Result<serde_json::Value> {
        self.inner.diagnostic_workflow_context()
    }
    fn diagnostic_run_snapshot(&mut self, run_id: u64) -> io::Result<serde_json::Value> {
        self.inner.diagnostic_run_snapshot(run_id)
    }
    fn diagnostic_artifact(&mut self, run_id: u64, artifact_id: u64) -> io::Result<Vec<u8>> {
        self.inner.diagnostic_artifact(run_id, artifact_id)
    }
    fn dispatch_diagnostic_workflow(
        &mut self,
        git_ref: &str,
        inputs: &serde_json::Map<String, serde_json::Value>,
    ) -> io::Result<gwt_github::client::http::DiagnosticDispatchAck> {
        self.inner.dispatch_diagnostic_workflow(git_ref, inputs)
    }
    fn require_isolated_administration(&self) -> io::Result<()> {
        self.inner.require_isolated_administration()
    }
    fn pm_settings_snapshot(
        &mut self,
        operation: &str,
        params: &serde_json::Value,
    ) -> io::Result<serde_json::Value> {
        self.inner.pm_settings_snapshot(operation, params)
    }
    fn pm_settings_mutate(
        &mut self,
        operation: &str,
        params: &serde_json::Value,
        before: &serde_json::Value,
    ) -> io::Result<serde_json::Value> {
        self.inner.pm_settings_mutate(operation, params, before)
    }
    fn create_github_discussion(
        &mut self,
        category: &str,
        title: &str,
        body: &str,
    ) -> io::Result<gwt_github::client::http::CreatedDiscussion> {
        self.inner.create_github_discussion(category, title, body)
    }
    fn required_status_checks(&mut self, branch: &str) -> io::Result<serde_json::Value> {
        self.inner.required_status_checks(branch)
    }
    fn update_required_status_checks(
        &mut self,
        branch: &str,
        settings: &serde_json::Value,
    ) -> io::Result<serde_json::Value> {
        self.inner.update_required_status_checks(branch, settings)
    }

    fn client(&self) -> &Self::Client {
        self.inner.client()
    }

    fn cache_root(&self) -> std::path::PathBuf {
        self.inner.cache_root()
    }

    fn repo_path(&self) -> &std::path::Path {
        self.inner.repo_path()
    }

    fn client_repository(&self) -> Option<(String, String)> {
        self.inner.client_repository()
    }
    fn deliver_feedback(
        &mut self,
        record: &gwt_core::feedback::PublicFeedback,
    ) -> Result<u64, gwt_github::client::OwnerMutationError> {
        self.inner.deliver_feedback(record)
    }
    fn spawn_feedback_worker(&mut self, id: &str) -> io::Result<()> {
        self.inner.spawn_feedback_worker(id)
    }
    fn deliver_auto_feedback(
        &mut self,
        snapshot: &gwt_core::feedback::auto_report::SafeAutoSnapshot,
    ) -> Result<u64, gwt_core::feedback::auto_report::AutoReason> {
        self.inner.deliver_auto_feedback(snapshot)
    }

    fn stdout(&mut self) -> &mut dyn io::Write {
        self.stdout
    }

    fn stderr(&mut self) -> &mut dyn io::Write {
        self.inner.stderr()
    }

    fn read_stdin(&mut self) -> io::Result<String> {
        self.inner.read_stdin()
    }

    fn read_file(&self, path: &str) -> io::Result<String> {
        self.inner.read_file(path)
    }

    fn create_issue_in_repo(
        &mut self,
        owner: &str,
        repo: &str,
        title: &str,
        body: &str,
        labels: &[String],
    ) -> io::Result<IssueSnapshot> {
        self.inner
            .create_issue_in_repo(owner, repo, title, body, labels)
    }

    fn fetch_linked_prs(&mut self, number: IssueNumber) -> io::Result<Vec<LinkedPrSummary>> {
        self.inner.fetch_linked_prs(number)
    }

    fn fetch_current_pr(&mut self) -> io::Result<Option<PrStatus>> {
        self.inner.fetch_current_pr()
    }

    fn fetch_completion_pr_candidates(
        &mut self,
        number: Option<u64>,
    ) -> io::Result<Vec<crate::cli::CompletionPrCandidate>> {
        self.inner.fetch_completion_pr_candidates(number)
    }

    fn create_pr(
        &mut self,
        base: &str,
        head: Option<&str>,
        title: &str,
        body: &str,
        labels: &[String],
        draft: bool,
    ) -> io::Result<PrStatus> {
        self.inner.create_pr(base, head, title, body, labels, draft)
    }

    fn compare_pr_head(
        &mut self,
        base: &str,
        head: Option<&str>,
        verified: Option<&str>,
    ) -> io::Result<Option<crate::cli::pr::head_check::HeadCheck>> {
        self.inner.compare_pr_head(base, head, verified)
    }
    fn inspect_pr_head(
        &mut self,
        base: &str,
        head: Option<&str>,
        verified: &str,
    ) -> io::Result<Option<crate::cli::pr::head_check::HeadCheck>> {
        self.inner.inspect_pr_head(base, head, verified)
    }
    fn fetch_pr_head_sha(&mut self, number: u64) -> io::Result<Option<String>> {
        self.inner.fetch_pr_head_sha(number)
    }
    fn fetch_pr_head(&mut self, number: u64) -> io::Result<crate::cli::pr::PrHeadRead> {
        self.inner.fetch_pr_head(number)
    }
    fn fetch_ci_delivery_snapshot(
        &mut self,
        base: &str,
        head: &str,
    ) -> io::Result<crate::cli::pr::ci_delivery::CiSnapshot> {
        self.inner.fetch_ci_delivery_snapshot(base, head)
    }
    fn merged_required_ci_passed(&mut self, number: u64, reviewed_sha: &str) -> Result<(), String> {
        self.inner.merged_required_ci_passed(number, reviewed_sha)
    }
    fn fetch_completion_pr(
        &mut self,
        number: u64,
    ) -> io::Result<gwt_git::pr_status::PrCompletionSnapshot> {
        self.inner.fetch_completion_pr(number)
    }
    fn enable_pr_auto_merge(
        &mut self,
        number: u64,
        reviewed_head_sha: &str,
    ) -> io::Result<serde_json::Value> {
        self.inner.enable_pr_auto_merge(number, reviewed_head_sha)
    }
    fn hidden_in_change(
        &mut self,
        base: &str,
        head: &str,
    ) -> io::Result<gwt_core::hidden_text::HiddenInChange> {
        self.inner.hidden_in_change(base, head)
    }
    fn hidden_in_pr(
        &mut self,
        number: u64,
    ) -> io::Result<(String, gwt_core::hidden_text::HiddenInChange)> {
        self.inner.hidden_in_pr(number)
    }
    fn fetch_auto_merge_pr(
        &mut self,
        number: u64,
    ) -> io::Result<gwt_git::pr_status::PrCompletionSnapshot> {
        self.inner.fetch_auto_merge_pr(number)
    }
    fn edit_pr(
        &mut self,
        number: u64,
        base: Option<&str>,
        title: Option<&str>,
        body: Option<&str>,
        add_labels: &[String],
    ) -> io::Result<PrStatus> {
        self.inner.edit_pr(number, base, title, body, add_labels)
    }
    fn close_pr(&mut self, number: u64, comment: Option<&str>) -> io::Result<PrStatus> {
        self.inner.close_pr(number, comment)
    }

    fn fetch_pr(&mut self, number: u64) -> io::Result<PrStatus> {
        self.inner.fetch_pr(number)
    }

    fn fetch_pr_quarantine_context(
        &mut self,
        number: u64,
    ) -> io::Result<crate::cli::pr::PrQuarantineContext> {
        self.inner.fetch_pr_quarantine_context(number)
    }

    fn list_open_prs(
        &mut self,
        options: &gwt_git::PrInventoryOptions,
    ) -> io::Result<gwt_git::PrInventoryRead> {
        self.inner.list_open_prs(options)
    }

    fn probe_github_rate_limit(&mut self) -> io::Result<String> {
        self.inner.probe_github_rate_limit()
    }

    fn mark_pr_ready(&mut self, number: u64) -> io::Result<PrStatus> {
        self.inner.mark_pr_ready(number)
    }

    fn convert_pr_to_draft(&mut self, number: u64) -> io::Result<PrStatus> {
        self.inner.convert_pr_to_draft(number)
    }

    fn update_pr_branch(
        &mut self,
        number: u64,
    ) -> io::Result<crate::cli::pr::types::PrUpdateBranchResult> {
        self.inner.update_pr_branch(number)
    }

    fn comment_on_pr(&mut self, number: u64, body: &str) -> io::Result<()> {
        self.inner.comment_on_pr(number, body)
    }

    fn fetch_pr_reviews(&mut self, number: u64) -> io::Result<Vec<PrReview>> {
        self.inner.fetch_pr_reviews(number)
    }

    fn fetch_pr_review_threads(&mut self, number: u64) -> io::Result<Vec<PrReviewThread>> {
        self.inner.fetch_pr_review_threads(number)
    }

    fn reply_and_resolve_pr_review_threads(
        &mut self,
        number: u64,
        body: &str,
        thread_id: Option<&str>,
    ) -> io::Result<usize> {
        self.inner
            .reply_and_resolve_pr_review_threads(number, body, thread_id)
    }

    fn fetch_pr_checks(&mut self, number: u64) -> io::Result<PrChecksSummary> {
        self.inner.fetch_pr_checks(number)
    }

    fn fetch_actions_run_log(&mut self, run_id: u64) -> io::Result<String> {
        self.inner.fetch_actions_run_log(run_id)
    }

    fn fetch_actions_job_log(&mut self, job_id: u64) -> io::Result<String> {
        self.inner.fetch_actions_job_log(job_id)
    }

    fn rerun_actions(&mut self, target: crate::cli::ActionsRerunTarget) -> io::Result<String> {
        self.inner.rerun_actions(target)
    }

    fn dispatch_actions(&mut self, call: crate::cli::ActionsDispatchCall) -> io::Result<String> {
        self.inner.dispatch_actions(call)
    }

    fn cancel_actions(&mut self, run_id: u64) -> io::Result<String> {
        self.inner.cancel_actions(run_id)
    }

    fn fetch_queued_actions(&mut self) -> io::Result<String> {
        self.inner.fetch_queued_actions()
    }

    fn run_internal_command(
        &mut self,
        args: &[String],
        stdin: &str,
    ) -> io::Result<InternalCommandOutput> {
        self.inner.run_internal_command(args, stdin)
    }
}
