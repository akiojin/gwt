//! In-memory [`TestEnv`] used by `cli` family tests (SPEC-1942 SC-027 split).
//!
//! Captures stdout / stderr buffers, file inputs, fake gh responses, and
//! call logs so tests can assert on dispatch behaviour without touching the
//! filesystem or spawning real subprocesses.

use std::{
    collections::HashMap,
    io::{self},
    path::PathBuf,
};

use gwt_git::PrStatus;
use gwt_github::{
    client::{fake::FakeIssueClient, IssueClient},
    IssueNumber, IssueSnapshot,
};

use super::{CliEnv, InternalCommandCall, InternalCommandOutput};

use crate::cli::{
    LinkedPrSummary, PrChecksSummary, PrCreateCall, PrEditCall, PrReview, PrReviewThread,
};

/// Test-visible log entry for repository-targeted Issue creation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetIssueCreateCall {
    pub owner: String,
    pub repo: String,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
}

pub struct TestEnv {
    pub diagnostic_repository: Option<(String, String)>,
    pub diagnostic_context: Option<serde_json::Value>,
    pub diagnostic_runs: HashMap<u64, serde_json::Value>,
    pub diagnostic_artifacts: HashMap<u64, Vec<u8>>,
    pub diagnostic_dispatches: Vec<serde_json::Map<String, serde_json::Value>>,
    pub diagnostic_dispatch_results:
        std::collections::VecDeque<io::Result<gwt_github::client::http::DiagnosticDispatchAck>>,
    pub release_policy_context_hook:
        Option<Box<dyn FnMut() -> io::Result<crate::cli::ReleasePolicyContext> + Send>>,
    pub release_policy_contexts:
        std::collections::VecDeque<io::Result<crate::cli::ReleasePolicyContext>>,
    pub client: FakeIssueClient,
    pub cache_root: PathBuf,
    pub repo_path: PathBuf,
    pub github_writer: Option<crate::session_launch::GithubWriter>,
    pub stdin: String,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub files: HashMap<String, String>,
    pub target_issue_create_call_log: Vec<TargetIssueCreateCall>,
    pub feedback_worker_ids: Vec<String>,
    pub feedback_worker_error: Option<String>,
    pub linked_prs: HashMap<u64, Vec<LinkedPrSummary>>,
    pub linked_pr_errors: HashMap<u64, String>,
    pub linked_pr_call_log: Vec<u64>,
    pub current_pr: Option<PrStatus>,
    pub open_head_repositories: std::collections::HashMap<u64, String>,
    pub hidden_in_change: gwt_core::hidden_text::HiddenInChange,
    pub completion_prs: HashMap<u64, gwt_git::pr_status::PrCompletionSnapshot>,
    /// The `(PR, head SHA)` pairs that merged with every required check passed.
    pub merged_ci_passed: Vec<(u64, String)>,
    pub completion_prs_after_ready: HashMap<u64, gwt_git::pr_status::PrCompletionSnapshot>,
    pub completion_pr_call_log: Vec<u64>,
    pub completion_pr_read_hook: Option<Box<dyn FnMut(usize) + Send>>,
    pub completion_pr_candidates_call_count: usize,
    pub pr_auto_merge_call_log: Vec<(u64, String)>,
    pub prs: HashMap<u64, PrStatus>,
    pub pr_quarantine_contexts: HashMap<u64, crate::cli::pr::PrQuarantineContext>,
    pub created_pr: Option<PrStatus>,
    pub ci_delivery_snapshots: std::collections::VecDeque<crate::cli::pr::ci_delivery::CiSnapshot>,
    pub pr_comments: Vec<(u64, String)>,
    pub pr_create_call_log: Vec<PrCreateCall>,
    pub pr_edit_call_log: Vec<PrEditCall>,
    pub pr_reviews: HashMap<u64, Vec<PrReview>>,
    pub pr_review_threads: HashMap<u64, Vec<PrReviewThread>>,
    pub pr_checks: HashMap<u64, PrChecksSummary>,
    pub pr_current_call_count: usize,
    pub pr_list: Vec<gwt_git::PrInventoryItem>,
    pub pr_list_call_count: usize,
    pub pr_list_options: Option<gwt_git::PrInventoryOptions>,
    pub pr_unlanded_branches: Vec<gwt_git::UnlandedBranch>,
    /// Issue #3891: the `gh api rate_limit` payload `github.budget` reads.
    pub github_rate_limit_payload: Option<String>,
    pub github_rate_limit_probe_count: usize,
    pub pr_view_call_log: Vec<u64>,
    pub pr_ready_call_log: Vec<u64>,
    pub pr_draft_call_log: Vec<u64>,
    /// SPEC #3835 AC-15: every `pr.update_branch` target the command layer
    /// asked for, and the outcome each one is seeded to return.
    pub pr_update_branch_call_log: Vec<u64>,
    pub pr_update_branch_outcomes: HashMap<u64, crate::cli::PrUpdateBranchResult>,
    pub pr_reviews_call_log: Vec<u64>,
    pub pr_review_threads_call_log: Vec<u64>,
    pub pr_reply_and_resolve_call_log: Vec<(u64, String, Option<String>)>,
    pub pr_checks_call_log: Vec<u64>,
    pub run_logs: HashMap<u64, String>,
    pub run_log_call_log: Vec<u64>,
    pub job_logs: HashMap<u64, String>,
    pub job_log_call_log: Vec<u64>,
    /// Issue #3515: every `actions.rerun` target the command layer requested.
    pub rerun_call_log: Vec<crate::cli::ActionsRerunTarget>,
    /// Issue #3515: when set, `rerun_actions` refuses with this message.
    pub rerun_rejection: Option<String>,
    pub dispatch_call_log: Vec<crate::cli::ActionsDispatchCall>,
    pub cancel_call_log: Vec<u64>,
    pub cancel_rejection: Option<String>,
    pub queued_actions: Option<String>,
    pub queued_actions_call_count: usize,
    pub internal_command_call_log: Vec<InternalCommandCall>,
    pub discussion_create_call_log: Vec<(String, String, String)>,
    pub isolated_administration: bool,
    pub required_checks: serde_json::Value,
    pub required_checks_updates: Vec<(String, serde_json::Value)>,
}

impl TestEnv {
    pub fn new(cache_root: PathBuf) -> Self {
        let repo_path = cache_root.clone();
        TestEnv {
            diagnostic_repository: None,
            diagnostic_context: None,
            diagnostic_runs: Default::default(),
            diagnostic_artifacts: Default::default(),
            diagnostic_dispatches: Default::default(),
            diagnostic_dispatch_results: Default::default(),
            release_policy_context_hook: None,
            release_policy_contexts: Default::default(),
            client: FakeIssueClient::new(),
            cache_root,
            repo_path,
            github_writer: None,
            stdin: String::new(),
            stdout: Vec::new(),
            stderr: Vec::new(),
            files: HashMap::new(),
            target_issue_create_call_log: Vec::new(),
            feedback_worker_ids: Vec::new(),
            feedback_worker_error: None,
            linked_prs: HashMap::new(),
            linked_pr_errors: HashMap::new(),
            linked_pr_call_log: Vec::new(),
            current_pr: None,
            open_head_repositories: Default::default(),
            hidden_in_change: Default::default(),
            completion_prs: HashMap::new(),
            completion_prs_after_ready: HashMap::new(),
            merged_ci_passed: Vec::new(),
            completion_pr_call_log: Vec::new(),
            completion_pr_read_hook: None,
            completion_pr_candidates_call_count: 0,
            pr_auto_merge_call_log: Vec::new(),
            prs: HashMap::new(),
            pr_quarantine_contexts: HashMap::new(),
            created_pr: None,
            ci_delivery_snapshots: std::collections::VecDeque::new(),
            pr_comments: Vec::new(),
            pr_create_call_log: Vec::new(),
            pr_edit_call_log: Vec::new(),
            pr_reviews: HashMap::new(),
            pr_review_threads: HashMap::new(),
            pr_checks: HashMap::new(),
            pr_current_call_count: 0,
            pr_list: Vec::new(),
            pr_list_call_count: 0,
            pr_list_options: None,
            pr_unlanded_branches: Vec::new(),
            github_rate_limit_payload: None,
            github_rate_limit_probe_count: 0,
            pr_view_call_log: Vec::new(),
            pr_ready_call_log: Vec::new(),
            pr_draft_call_log: Vec::new(),
            pr_update_branch_call_log: Vec::new(),
            pr_update_branch_outcomes: HashMap::new(),
            pr_reviews_call_log: Vec::new(),
            pr_review_threads_call_log: Vec::new(),
            pr_reply_and_resolve_call_log: Vec::new(),
            pr_checks_call_log: Vec::new(),
            run_logs: HashMap::new(),
            run_log_call_log: Vec::new(),
            job_logs: HashMap::new(),
            job_log_call_log: Vec::new(),
            rerun_call_log: Vec::new(),
            rerun_rejection: None,
            dispatch_call_log: Vec::new(),
            cancel_call_log: Vec::new(),
            cancel_rejection: None,
            queued_actions: None,
            queued_actions_call_count: 0,
            internal_command_call_log: Vec::new(),
            discussion_create_call_log: Vec::new(),
            isolated_administration: false,
            required_checks: serde_json::json!({"strict":false,"checks":[]}),
            required_checks_updates: Vec::new(),
        }
    }

    pub fn seed_linked_prs(&mut self, number: u64, linked_prs: Vec<LinkedPrSummary>) {
        self.linked_prs.insert(number, linked_prs);
    }

    pub fn seed_linked_pr_error(&mut self, number: u64, message: impl Into<String>) {
        self.linked_pr_errors.insert(number, message.into());
    }

    pub fn linked_pr_calls(&self) -> Vec<u64> {
        self.linked_pr_call_log.clone()
    }

    pub fn clear_linked_pr_calls(&mut self) {
        self.linked_pr_call_log.clear();
    }

    pub fn seed_current_pr(&mut self, pr: Option<PrStatus>) {
        self.current_pr = pr;
    }

    pub fn seed_pr(&mut self, number: u64, pr: PrStatus) {
        self.prs.insert(number, pr);
    }

    pub fn seed_pr_inventory(&mut self, items: Vec<gwt_git::PrInventoryItem>) {
        self.pr_list = items;
    }

    pub fn seed_created_pr(&mut self, pr: PrStatus) {
        self.created_pr = Some(pr);
    }

    pub fn seed_pr_reviews(&mut self, number: u64, reviews: Vec<PrReview>) {
        self.pr_reviews.insert(number, reviews);
    }

    pub fn seed_pr_review_threads(&mut self, number: u64, threads: Vec<PrReviewThread>) {
        self.pr_review_threads.insert(number, threads);
    }

    pub fn seed_pr_checks(&mut self, number: u64, summary: PrChecksSummary) {
        self.pr_checks.insert(number, summary);
    }

    pub fn seed_run_log(&mut self, run_id: u64, log: impl Into<String>) {
        self.run_logs.insert(run_id, log.into());
    }

    /// Issue #3515: make the next `actions.rerun` fail the repository guard.
    pub fn seed_rerun_rejection(&mut self, message: impl Into<String>) {
        self.rerun_rejection = Some(message.into());
    }

    pub fn seed_cancel_rejection(&mut self, message: impl Into<String>) {
        self.cancel_rejection = Some(message.into());
    }

    pub fn seed_queued_actions(&mut self, runs: impl Into<String>) {
        self.queued_actions = Some(runs.into());
    }

    pub fn seed_job_log(&mut self, job_id: u64, log: impl Into<String>) {
        self.job_logs.insert(job_id, log.into());
    }
}

impl CliEnv for TestEnv {
    type Client = FakeIssueClient;
    fn github_writer(&self) -> Option<crate::session_launch::GithubWriter> {
        self.github_writer.clone()
    }
    fn client(&self) -> &Self::Client {
        &self.client
    }
    fn cache_root(&self) -> PathBuf {
        self.cache_root.clone()
    }
    fn repo_path(&self) -> &std::path::Path {
        &self.repo_path
    }
    fn deliver_feedback(
        &mut self,
        record: &gwt_core::feedback::PublicFeedback,
    ) -> Result<u64, gwt_github::client::OwnerMutationError> {
        super::super::feedback::send_to_upstream(&self.client, record)
    }
    fn spawn_feedback_worker(&mut self, id: &str) -> io::Result<()> {
        self.feedback_worker_ids.push(id.to_string());
        if let Some(error) = &self.feedback_worker_error {
            return Err(io::Error::other(error.clone()));
        }
        Ok(())
    }
    fn deliver_auto_feedback(
        &mut self,
        snapshot: &gwt_core::feedback::auto_report::SafeAutoSnapshot,
    ) -> Result<u64, gwt_core::feedback::auto_report::AutoReason> {
        super::super::feedback::send_auto_to_upstream_with_deadline(
            &self.client,
            snapshot,
            &self.repo_path,
            &gwt_github::client::ResolutionDeadline::new(
                std::time::Duration::from_secs(5),
                std::time::Duration::from_secs(120),
            ),
        )
    }
    fn stdout(&mut self) -> &mut dyn io::Write {
        &mut self.stdout
    }
    fn stderr(&mut self) -> &mut dyn io::Write {
        &mut self.stderr
    }
    fn read_stdin(&mut self) -> io::Result<String> {
        Ok(std::mem::take(&mut self.stdin))
    }
    fn read_file(&self, path: &str) -> io::Result<String> {
        self.files
            .get(path)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no such file: {path}")))
    }
    fn create_issue_in_repo(
        &mut self,
        owner: &str,
        repo: &str,
        title: &str,
        body: &str,
        labels: &[String],
    ) -> io::Result<IssueSnapshot> {
        self.target_issue_create_call_log
            .push(TargetIssueCreateCall {
                owner: owner.to_string(),
                repo: repo.to_string(),
                title: title.to_string(),
                body: body.to_string(),
                labels: labels.to_vec(),
            });
        self.client
            .create_issue(title, body, labels)
            .map_err(|err| io::Error::other(err.to_string()))
    }
    fn fetch_linked_prs(&mut self, number: IssueNumber) -> io::Result<Vec<LinkedPrSummary>> {
        self.linked_pr_call_log.push(number.0);
        if let Some(message) = self.linked_pr_errors.get(&number.0) {
            return Err(io::Error::other(message.clone()));
        }
        Ok(self.linked_prs.get(&number.0).cloned().unwrap_or_default())
    }
    fn fetch_current_pr(&mut self) -> io::Result<Option<PrStatus>> {
        self.pr_current_call_count += 1;
        Ok(self.current_pr.clone())
    }
    fn fetch_completion_pr_candidates(
        &mut self,
        number: Option<u64>,
    ) -> io::Result<Vec<crate::cli::CompletionPrCandidate>> {
        self.completion_pr_candidates_call_count += 1;
        if number.is_none() {
            crate::cli::pr::require_complete_candidate_page(self.completion_prs.len())?;
        }
        Ok(self
            .completion_prs
            .values()
            .filter(|snapshot| number.is_none_or(|number| snapshot.inventory.number == number))
            .map(|snapshot| crate::cli::CompletionPrCandidate {
                number: snapshot.inventory.number,
                url: snapshot.inventory.url.clone(),
                head_ref_name: snapshot.inventory.head_ref_name.clone(),
                head_sha: snapshot.head_sha.clone(),
                base_ref_name: snapshot.inventory.base_ref_name.clone(),
            })
            .collect())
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
        self.pr_create_call_log.push(PrCreateCall {
            base: base.to_string(),
            head: head.map(ToOwned::to_owned),
            title: title.to_string(),
            body: body.to_string(),
            labels: labels.to_vec(),
            draft,
        });
        self.created_pr
            .clone()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no created pr seeded"))
    }
    fn fetch_ci_delivery_snapshot(
        &mut self,
        _base: &str,
        _head: &str,
    ) -> io::Result<crate::cli::pr::ci_delivery::CiSnapshot> {
        self.ci_delivery_snapshots
            .pop_front()
            .ok_or_else(|| io::Error::other("canonical CI snapshot not seeded"))
    }
    fn compare_pr_head(
        &mut self,
        base: &str,
        head: Option<&str>,
        verified: Option<&str>,
    ) -> io::Result<Option<crate::cli::pr::head_check::HeadCheck>> {
        // GitHub transport is canned in TestEnv. Local bare-remote fixtures
        // deliberately exercise the real comparison without network access.
        let output = gwt_core::process::hidden_command("git")
            .args(["remote", "get-url", "origin"])
            .current_dir(&self.repo_path)
            .output()?;
        let remote = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !std::path::Path::new(&remote).exists() || remote.is_empty() {
            return Ok(None);
        }
        let current = gwt_core::process::hidden_command("git")
            .args(["branch", "--show-current"])
            .current_dir(&self.repo_path)
            .output()?;
        let current = String::from_utf8_lossy(&current.stdout).trim().to_string();
        crate::cli::pr::head_check::compare(
            &self.repo_path,
            "origin",
            head.unwrap_or(&current),
            base,
            verified.ok_or_else(|| io::Error::other("missing verified HEAD"))?,
        )
        .map(Some)
    }
    fn inspect_pr_head(
        &mut self,
        base: &str,
        head: Option<&str>,
        verified: &str,
    ) -> io::Result<Option<crate::cli::pr::head_check::HeadCheck>> {
        self.compare_pr_head(base, head, Some(verified))
    }
    fn fetch_pr_head_sha(&mut self, number: u64) -> io::Result<Option<String>> {
        if let Some(snapshot) = self.completion_prs.get(&number) {
            return Ok(Some(snapshot.head_sha.clone()));
        }
        let Some(pr) = self.prs.get(&number) else {
            return Ok(None);
        };
        let output = gwt_core::process::hidden_command("git")
            .args(["remote", "get-url", "origin"])
            .current_dir(&self.repo_path)
            .output()?;
        let remote = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if remote.is_empty() || !std::path::Path::new(&remote).exists() {
            return Ok(None);
        }
        let reference = format!("refs/heads/{}", pr.head_ref_name);
        let output = gwt_core::process::hidden_command("git")
            .args(["ls-remote", "--heads", "origin", &reference])
            .current_dir(&self.repo_path)
            .output()?;
        Ok(String::from_utf8_lossy(&output.stdout)
            .split_whitespace()
            .next()
            .map(str::to_string))
    }
    fn fetch_pr_head(&mut self, number: u64) -> io::Result<crate::cli::pr::PrHeadRead> {
        Ok(crate::cli::pr::PrHeadRead {
            body: self
                .pr_quarantine_contexts
                .get(&number)
                .map(|context| context.body.clone())
                .unwrap_or_default(),
            head_sha: self.fetch_pr_head_sha(number)?,
            base_ref_name: self
                .completion_prs
                .get(&number)
                .map(|snapshot| snapshot.inventory.base_ref_name.clone()),
            open_head_repository: self.open_head_repositories.get(&number).cloned(),
        })
    }
    fn merged_required_ci_passed(&mut self, number: u64, reviewed_sha: &str) -> Result<(), String> {
        if self
            .merged_ci_passed
            .contains(&(number, reviewed_sha.to_string()))
        {
            Ok(())
        } else {
            Err(format!("PR #{number} has no passed required CI"))
        }
    }
    fn fetch_completion_pr(
        &mut self,
        number: u64,
    ) -> io::Result<gwt_git::pr_status::PrCompletionSnapshot> {
        self.completion_pr_call_log.push(number);
        if let Some(hook) = self.completion_pr_read_hook.as_mut() {
            hook(self.completion_pr_call_log.len());
        }
        self.completion_prs
            .get(&number)
            .cloned()
            .ok_or_else(|| io::Error::other(format!("no completion PR snapshot: {number}")))
    }
    fn enable_pr_auto_merge(
        &mut self,
        number: u64,
        reviewed_head_sha: &str,
    ) -> io::Result<serde_json::Value> {
        self.pr_auto_merge_call_log
            .push((number, reviewed_head_sha.to_string()));
        let snapshot = self
            .completion_prs
            .get_mut(&number)
            .ok_or_else(|| io::Error::other("no auto-merge PR"))?;
        if snapshot.head_sha != reviewed_head_sha {
            return Err(io::Error::other("PR head changed"));
        }
        snapshot.inventory.auto_merge_enabled = true;
        Ok(
            serde_json::json!({"number":number,"reviewed_head_sha":reviewed_head_sha,"auto_merge_enabled":true,"state":"OPEN"}),
        )
    }
    fn hidden_in_change(
        &mut self,
        _base: &str,
        _head: &str,
    ) -> io::Result<gwt_core::hidden_text::HiddenInChange> {
        Ok(self.hidden_in_change.clone())
    }
    fn hidden_in_pr(
        &mut self,
        number: u64,
    ) -> io::Result<(String, gwt_core::hidden_text::HiddenInChange)> {
        Ok((format!("work/pr-{number}"), self.hidden_in_change.clone()))
    }
    fn fetch_auto_merge_pr(
        &mut self,
        number: u64,
    ) -> io::Result<gwt_git::pr_status::PrCompletionSnapshot> {
        self.fetch_completion_pr(number)
    }
    fn edit_pr(
        &mut self,
        number: u64,
        base: Option<&str>,
        title: Option<&str>,
        body: Option<&str>,
        add_labels: &[String],
    ) -> io::Result<PrStatus> {
        self.pr_edit_call_log.push(PrEditCall {
            number,
            base: base.map(ToOwned::to_owned),
            title: title.map(ToOwned::to_owned),
            body: body.map(ToOwned::to_owned),
            add_labels: add_labels.to_vec(),
        });
        self.prs
            .get(&number)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no pr: {number}")))
    }
    fn close_pr(&mut self, number: u64, comment: Option<&str>) -> io::Result<PrStatus> {
        let mut pr = self.fetch_pr(number)?;
        if let Some(comment) = comment {
            self.comment_on_pr(number, comment)?;
        }
        pr.state = gwt_git::pr_status::PrState::Closed;
        self.prs.insert(number, pr.clone());
        Ok(pr)
    }
    fn fetch_pr(&mut self, number: u64) -> io::Result<PrStatus> {
        self.pr_view_call_log.push(number);
        self.prs
            .get(&number)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no pr: {number}")))
    }
    fn fetch_pr_quarantine_context(
        &mut self,
        number: u64,
    ) -> io::Result<crate::cli::pr::PrQuarantineContext> {
        self.pr_quarantine_contexts
            .get(&number)
            .cloned()
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("no PR quarantine context: {number}"),
                )
            })
    }
    fn list_open_prs(
        &mut self,
        options: &gwt_git::PrInventoryOptions,
    ) -> io::Result<gwt_git::PrInventoryRead> {
        self.pr_list_call_count += 1;
        self.pr_list_options = Some(options.clone());
        Ok(gwt_git::PrInventoryRead {
            items: self.pr_list.clone(),
            source: "github",
            fetched_at: None,
            cache_age_secs: Some(0),
            throttled: None,
            github_calls: 1,
            hydrated: 0,
            skipped_unchanged: self.pr_list.len(),
            unlanded_branches: self.pr_unlanded_branches.clone(),
        })
    }
    fn probe_github_rate_limit(&mut self) -> io::Result<String> {
        self.github_rate_limit_probe_count += 1;
        self.github_rate_limit_payload.clone().ok_or_else(|| {
            io::Error::other("gh api rate_limit: no payload seeded in TestEnv".to_string())
        })
    }
    fn mark_pr_ready(&mut self, number: u64) -> io::Result<PrStatus> {
        self.pr_ready_call_log.push(number);
        if let Some(snapshot) = self.completion_prs_after_ready.remove(&number) {
            self.completion_prs.insert(number, snapshot);
        } else if let Some(snapshot) = self.completion_prs.get_mut(&number) {
            snapshot.inventory.is_draft = false;
        }
        self.prs
            .get(&number)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no pr: {number}")))
    }
    fn convert_pr_to_draft(&mut self, number: u64) -> io::Result<PrStatus> {
        self.pr_draft_call_log.push(number);
        self.prs
            .get(&number)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no pr: {number}")))
    }
    fn update_pr_branch(&mut self, number: u64) -> io::Result<crate::cli::PrUpdateBranchResult> {
        self.pr_update_branch_call_log.push(number);
        self.pr_update_branch_outcomes
            .get(&number)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no pr: {number}")))
    }
    fn comment_on_pr(&mut self, number: u64, body: &str) -> io::Result<()> {
        self.pr_comments.push((number, body.to_string()));
        Ok(())
    }
    fn fetch_pr_reviews(&mut self, number: u64) -> io::Result<Vec<PrReview>> {
        self.pr_reviews_call_log.push(number);
        Ok(self.pr_reviews.get(&number).cloned().unwrap_or_default())
    }
    fn fetch_pr_review_threads(&mut self, number: u64) -> io::Result<Vec<PrReviewThread>> {
        self.pr_review_threads_call_log.push(number);
        Ok(self
            .pr_review_threads
            .get(&number)
            .cloned()
            .unwrap_or_default())
    }
    fn reply_and_resolve_pr_review_threads(
        &mut self,
        number: u64,
        body: &str,
        thread_id: Option<&str>,
    ) -> io::Result<usize> {
        self.pr_reply_and_resolve_call_log.push((
            number,
            body.to_string(),
            thread_id.map(str::to_owned),
        ));
        let threads = self
            .pr_review_threads
            .get(&number)
            .map(Vec::as_slice)
            .unwrap_or_default();
        if let Some(id) = thread_id {
            if !threads.iter().any(|thread| thread.id == id) {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("review thread {id} not found on PR #{number}"),
                ));
            }
        }
        Ok(threads
            .iter()
            .filter(|thread| !thread.is_resolved && thread_id.is_none_or(|id| thread.id == id))
            .count())
    }
    fn fetch_pr_checks(&mut self, number: u64) -> io::Result<PrChecksSummary> {
        self.pr_checks_call_log.push(number);
        self.pr_checks.get(&number).cloned().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, format!("no pr checks: {number}"))
        })
    }
    fn fetch_actions_run_log(&mut self, run_id: u64) -> io::Result<String> {
        self.run_log_call_log.push(run_id);
        self.run_logs
            .get(&run_id)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no run log: {run_id}")))
    }
    fn fetch_actions_job_log(&mut self, job_id: u64) -> io::Result<String> {
        self.job_log_call_log.push(job_id);
        self.job_logs
            .get(&job_id)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no job log: {job_id}")))
    }
    fn rerun_actions(&mut self, target: crate::cli::ActionsRerunTarget) -> io::Result<String> {
        self.rerun_call_log.push(target.clone());
        if let Some(message) = self.rerun_rejection.clone() {
            return Err(io::Error::other(message));
        }
        Ok(format!("rerun requested for {target:?}"))
    }

    fn github_repository(&self) -> io::Result<(String, String)> {
        if let Some(repository) = &self.diagnostic_repository {
            return Ok(repository.clone());
        }
        Ok(("owner".into(), "repo".into()))
    }
    fn diagnostic_workflow_context(&mut self) -> io::Result<serde_json::Value> {
        self.diagnostic_context
            .clone()
            .ok_or_else(super::super::actions::diagnostic::unavailable)
    }
    fn diagnostic_run_snapshot(&mut self, run_id: u64) -> io::Result<serde_json::Value> {
        self.diagnostic_runs
            .get(&run_id)
            .cloned()
            .ok_or_else(super::super::actions::diagnostic::unavailable)
    }
    fn diagnostic_artifact(&mut self, _run_id: u64, artifact_id: u64) -> io::Result<Vec<u8>> {
        self.diagnostic_artifacts
            .get(&artifact_id)
            .cloned()
            .ok_or_else(super::super::actions::diagnostic::unavailable)
    }
    fn dispatch_diagnostic_workflow(
        &mut self,
        _git_ref: &str,
        inputs: &serde_json::Map<String, serde_json::Value>,
    ) -> io::Result<gwt_github::client::http::DiagnosticDispatchAck> {
        self.diagnostic_dispatches.push(inputs.clone());
        self.diagnostic_dispatch_results
            .pop_front()
            .unwrap_or_else(|| Err(super::super::actions::diagnostic::unavailable()))
    }
    fn release_policy_context(&mut self) -> io::Result<crate::cli::ReleasePolicyContext> {
        if let Some(hook) = &mut self.release_policy_context_hook {
            return hook();
        }
        self.release_policy_contexts
            .pop_front()
            .unwrap_or_else(|| super::super::actions::release_policy::context(&self.repo_path))
    }
    fn require_isolated_administration(&self) -> io::Result<()> {
        if self.isolated_administration {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "no isolated PM administration identity",
        ))
    }
    fn pm_settings_snapshot(
        &mut self,
        _operation: &str,
        _params: &serde_json::Value,
    ) -> io::Result<serde_json::Value> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "use production loopback fixture for bounded GitHub settings",
        ))
    }
    fn pm_settings_mutate(
        &mut self,
        _operation: &str,
        _params: &serde_json::Value,
        _before: &serde_json::Value,
    ) -> io::Result<serde_json::Value> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "use production loopback fixture for bounded GitHub settings",
        ))
    }
    fn create_github_discussion(
        &mut self,
        category: &str,
        title: &str,
        body: &str,
    ) -> io::Result<gwt_github::client::http::CreatedDiscussion> {
        self.discussion_create_call_log
            .push((category.into(), title.into(), body.into()));
        Ok(gwt_github::client::http::CreatedDiscussion {
            id: "discussion-17".into(),
            number: 17,
            url: "https://github.com/owner/repo/discussions/17".into(),
        })
    }
    fn required_status_checks(&mut self, _branch: &str) -> io::Result<serde_json::Value> {
        Ok(self.required_checks.clone())
    }
    fn update_required_status_checks(
        &mut self,
        branch: &str,
        settings: &serde_json::Value,
    ) -> io::Result<serde_json::Value> {
        self.required_checks_updates
            .push((branch.into(), settings.clone()));
        self.required_checks["checks"] = settings["checks"].clone();
        for check in self.required_checks["checks"]
            .as_array_mut()
            .expect("fixture checks")
        {
            if check.get("app_id").is_none() {
                check["app_id"] = serde_json::Value::Null;
            }
        }
        Ok(self.required_checks.clone())
    }
    fn dispatch_actions(&mut self, call: crate::cli::ActionsDispatchCall) -> io::Result<String> {
        self.dispatch_call_log.push(call);
        Ok("workflow dispatch requested".into())
    }

    fn cancel_actions(&mut self, run_id: u64) -> io::Result<String> {
        self.cancel_call_log.push(run_id);
        if let Some(message) = self.cancel_rejection.clone() {
            return Err(io::Error::other(message));
        }
        Ok(format!("cancel requested for run {run_id}"))
    }
    fn fetch_queued_actions(&mut self) -> io::Result<String> {
        self.queued_actions_call_count += 1;
        self.queued_actions
            .clone()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no queued actions"))
    }
    fn run_internal_command(
        &mut self,
        args: &[String],
        stdin: &str,
    ) -> io::Result<InternalCommandOutput> {
        self.internal_command_call_log.push(InternalCommandCall {
            args: args.to_vec(),
            stdin: stdin.to_string(),
        });

        let mut child = TestEnv::new(self.cache_root.clone());
        child.repo_path = self.repo_path.clone();
        child.stdin = stdin.to_string();
        child.files = self.files.clone();
        let status = super::dispatch(&mut child, args);
        Ok(InternalCommandOutput {
            status,
            stdout: child.stdout,
            stderr: child.stderr,
        })
    }
}
