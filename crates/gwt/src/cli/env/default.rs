//! Production [`DefaultCliEnv`] + [`LazyIssueClient`] (SPEC-1942 SC-027 split).
//!
//! Hosts the runtime [`CliEnv`] implementation that talks to live `gh` /
//! HTTP / filesystem. Tests should use [`super::test_env::TestEnv`] instead.

use std::{
    fs,
    io::{self},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, OnceLock},
};

use gwt_git::PrStatus;
use gwt_github::{
    client::{http::HttpIssueClient, IssueClient},
    IssueNumber, IssueSnapshot, SpecListFilter,
};

use super::{CliEnv, InternalCommandOutput};

use crate::cli::{LinkedPrSummary, PrChecksSummary, PrCreateCall, PrReview, PrReviewThread};

pub type IssueClientFactory =
    dyn Fn(&str, &str) -> Result<HttpIssueClient, gwt_github::client::ApiError> + Send + Sync;
pub struct LazyIssueClient {
    owner: String,
    repo: String,
    factory: Arc<IssueClientFactory>,
    resolved: OnceLock<HttpIssueClient>,
}

impl LazyIssueClient {
    pub(super) fn new_with_factory(
        owner: &str,
        repo: &str,
        factory: Arc<IssueClientFactory>,
    ) -> Self {
        Self {
            owner: owner.to_string(),
            repo: repo.to_string(),
            factory,
            resolved: OnceLock::new(),
        }
    }

    fn resolve(&self) -> Result<&HttpIssueClient, gwt_github::client::ApiError> {
        if let Some(client) = self.resolved.get() {
            return Ok(client);
        }

        let client = (self.factory)(&self.owner, &self.repo)?;
        let _ = self.resolved.set(client);
        self.resolved.get().ok_or_else(|| {
            gwt_github::client::ApiError::Unexpected(
                "lazy issue client failed to initialize".to_string(),
            )
        })
    }
}

impl IssueClient for LazyIssueClient {
    fn viewer_can_update_issue(&self, number: IssueNumber) -> Result<bool, gwt_github::client::ApiError> {
        self.resolve()?.viewer_can_update_issue(number)
    }

    fn authenticated_login(&self) -> Result<Option<String>, gwt_github::client::ApiError> {
        self.resolve()?.authenticated_login()
    }

    fn fetch_label_assignment(
        &self,
        number: IssueNumber,
        label: &str,
    ) -> Result<Option<gwt_github::client::LabelAssignment>, gwt_github::client::ApiError> {
        self.resolve()?.fetch_label_assignment(number, label)
    }

    fn fetch(
        &self,
        number: IssueNumber,
        since: Option<&gwt_github::client::UpdatedAt>,
    ) -> Result<gwt_github::client::FetchResult, gwt_github::client::ApiError> {
        self.resolve()?.fetch(number, since)
    }

    fn fetch_for_staged_cleanup(
        &self,
        number: IssueNumber,
    ) -> Result<IssueSnapshot, gwt_github::client::ApiError> {
        self.resolve()?.fetch_for_staged_cleanup(number)
    }

    fn patch_body(
        &self,
        number: IssueNumber,
        new_body: &str,
    ) -> Result<gwt_github::client::IssueSnapshot, gwt_github::client::ApiError> {
        self.resolve()?.patch_body(number, new_body)
    }

    fn patch_title(
        &self,
        number: IssueNumber,
        new_title: &str,
    ) -> Result<gwt_github::client::IssueSnapshot, gwt_github::client::ApiError> {
        self.resolve()?.patch_title(number, new_title)
    }
    fn patch_issue_fields(
        &self,
        number: IssueNumber,
        fields: &gwt_github::client::IssueFieldsPatch,
    ) -> Result<gwt_github::client::IssueSnapshot, gwt_github::client::ApiError> {
        self.resolve()?.patch_issue_fields(number, fields)
    }

    fn patch_comment(
        &self,
        comment_id: gwt_github::client::CommentId,
        new_body: &str,
    ) -> Result<gwt_github::client::CommentSnapshot, gwt_github::client::ApiError> {
        self.resolve()?.patch_comment(comment_id, new_body)
    }

    fn create_comment(
        &self,
        number: IssueNumber,
        body: &str,
    ) -> Result<gwt_github::client::CommentSnapshot, gwt_github::client::ApiError> {
        self.resolve()?.create_comment(number, body)
    }

    fn delete_comment(
        &self,
        comment_id: gwt_github::client::CommentId,
    ) -> Result<(), gwt_github::client::ApiError> {
        self.resolve()?.delete_comment(comment_id)
    }

    fn create_issue(
        &self,
        title: &str,
        body: &str,
        labels: &[String],
    ) -> Result<gwt_github::client::IssueSnapshot, gwt_github::client::ApiError> {
        self.resolve()?.create_issue(title, body, labels)
    }

    fn set_labels(
        &self,
        number: IssueNumber,
        labels: &[String],
    ) -> Result<gwt_github::client::IssueSnapshot, gwt_github::client::ApiError> {
        self.resolve()?.set_labels(number, labels)
    }

    fn set_state(
        &self,
        number: IssueNumber,
        state: gwt_github::client::IssueState,
        reason: Option<gwt_github::client::IssueCloseReason>,
    ) -> Result<gwt_github::client::IssueSnapshot, gwt_github::client::ApiError> {
        self.resolve()?.set_state(number, state, reason)
    }

    fn add_labels_mutation(
        &self,
        number: IssueNumber,
        labels: &[String],
    ) -> gwt_github::client::OwnerMutationResult<()> {
        self.resolve()
            .map_err(gwt_github::client::OwnerMutationError::PreSubmit)?
            .add_labels_mutation(number, labels)
    }

    fn remove_label_mutation(
        &self,
        number: IssueNumber,
        label: &str,
    ) -> gwt_github::client::OwnerMutationResult<()> {
        self.resolve()
            .map_err(gwt_github::client::OwnerMutationError::PreSubmit)?
            .remove_label_mutation(number, label)
    }

    fn list_spec_issues(
        &self,
        filter: &SpecListFilter,
    ) -> Result<Vec<gwt_github::client::SpecSummary>, gwt_github::client::ApiError> {
        self.resolve()?.list_spec_issues(filter)
    }

    fn list_themes(
        &self,
    ) -> Result<gwt_github::client::ThemeListing, gwt_github::client::ApiError> {
        self.resolve()?.list_themes()
    }

    fn fetch_issue_placement(
        &self,
        number: IssueNumber,
    ) -> Result<gwt_github::client::IssuePlacement, gwt_github::client::ApiError> {
        self.resolve()?.fetch_issue_placement(number)
    }

    fn add_sub_issue(
        &self,
        parent: IssueNumber,
        issue: IssueNumber,
        replace_parent: bool,
    ) -> Result<(), gwt_github::client::ApiError> {
        self.resolve()?.add_sub_issue(parent, issue, replace_parent)
    }

    fn list_open_sub_issues(
        &self,
        parent: IssueNumber,
    ) -> Result<Vec<IssueNumber>, gwt_github::client::ApiError> {
        self.resolve()?.list_open_sub_issues(parent)
    }

    fn remove_sub_issue(
        &self,
        parent: IssueNumber,
        issue: IssueNumber,
    ) -> Result<(), gwt_github::client::ApiError> {
        self.resolve()?.remove_sub_issue(parent, issue)
    }

    fn list_recent_open_issues(
        &self,
    ) -> Result<Vec<gwt_github::client::IssueSnapshot>, gwt_github::client::ApiError> {
        self.resolve()?.list_recent_open_issues()
    }
}

/// Default production [`CliEnv`] that defers GitHub auth until a command
pub struct DefaultCliEnv {
    client: LazyIssueClient,
    client_factory: Arc<IssueClientFactory>,
    cache_root: PathBuf,
    repo_path: PathBuf,
    owner: String,
    repo: String,
    stdout: io::Stdout,
    stderr: io::Stderr,
}

impl DefaultCliEnv {
    pub fn new(owner: &str, repo: &str, repo_path: PathBuf) -> Self {
        Self::new_with_client_factory(
            owner,
            repo,
            repo_path,
            Arc::new(HttpIssueClient::from_runtime_environment),
        )
    }

    pub(super) fn new_with_client_factory(
        owner: &str,
        repo: &str,
        repo_path: PathBuf,
        factory: Arc<IssueClientFactory>,
    ) -> Self {
        let cache_root = crate::issue_cache::issue_cache_root_for_repo_path(&repo_path)
            .unwrap_or_else(|| crate::issue_cache::issue_cache_root_for_repo_slug(owner, repo));
        Self::new_with_client_factory_and_cache_root(owner, repo, repo_path, cache_root, factory)
    }

    pub(super) fn new_with_client_factory_and_cache_root(
        owner: &str,
        repo: &str,
        repo_path: PathBuf,
        cache_root: PathBuf,
        factory: Arc<IssueClientFactory>,
    ) -> Self {
        DefaultCliEnv {
            client: LazyIssueClient::new_with_factory(owner, repo, factory.clone()),
            client_factory: factory,
            cache_root,
            repo_path,
            owner: owner.to_string(),
            repo: repo.to_string(),
            stdout: io::stdout(),
            stderr: io::stderr(),
        }
    }

    /// Build an env for hook dispatch without eagerly resolving GitHub auth.
    ///
    /// The inner `HttpIssueClient` is constructed with an empty token
    /// and empty owner/repo strings.
    pub fn new_for_hooks() -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let project = crate::pm_registry::pm_worktree_for_runtime_dir(&cwd).unwrap_or(cwd);
        Self::new_for_hooks_at(project)
    }

    /// Build a hook environment for an explicitly resolved worktree.
    pub fn new_for_hooks_at(repo_path: PathBuf) -> Self {
        Self::new_with_client_factory_and_cache_root(
            "",
            "",
            repo_path,
            crate::issue_cache::detached_issue_cache_root(),
            Arc::new(|_, _| {
                let transport = gwt_github::client::http::ReqwestTransport::new()
                    .map_err(|e| gwt_github::client::ApiError::Network(e.to_string()))?;
                Ok(HttpIssueClient::with_transport(
                    transport,
                    String::new(),
                    "",
                    "",
                ))
            }),
        )
    }

    /// Aim GitHub and its Issue cache at the project the caller named, when
    /// that is another repository than the one it runs in (Issue #5909). The
    /// caller stays where it is: `repo_path` does not change.
    pub fn for_named_project(self, project_root: &Path) -> Self {
        self.for_named_project_with_factory(
            project_root,
            Arc::new(HttpIssueClient::from_runtime_environment),
        )
    }

    pub(super) fn for_named_project_with_factory(
        mut self,
        project_root: &Path,
        factory: Arc<IssueClientFactory>,
    ) -> Self {
        let project_root = self.repo_path.join(project_root);
        if gwt_core::repo_hash::same_repository(&self.repo_path, &project_root) {
            return self;
        }
        // Without a GitHub repository of its own there is nothing to talk to.
        // The caller's repository must not answer in its place.
        let (coordinates, factory): (_, Arc<IssueClientFactory>) =
            match crate::scheduler_worker::github_remote_owner_and_repo(&project_root) {
                Ok(coordinates) => (coordinates, factory),
                Err(error) => {
                    let message =
                        format!("the named project has no usable GitHub repository: {error}");
                    (
                        Default::default(),
                        Arc::new(move |_: &str, _: &str| {
                            Err(gwt_github::client::ApiError::Network(message.clone()))
                        }),
                    )
                }
            };
        (self.owner, self.repo) = coordinates;
        self.cache_root =
            crate::issue_cache::issue_cache_root_for_repo_path_or_detached(&project_root);
        self.client = LazyIssueClient::new_with_factory(&self.owner, &self.repo, factory.clone());
        self.client_factory = factory;
        self
    }
}

impl CliEnv for DefaultCliEnv {
    type Client = LazyIssueClient;

    fn client(&self) -> &Self::Client {
        &self.client
    }
    fn cache_root(&self) -> PathBuf {
        self.cache_root.clone()
    }
    fn repo_path(&self) -> &std::path::Path {
        &self.repo_path
    }
    fn client_repository(&self) -> Option<(String, String)> {
        (!self.owner.is_empty()).then(|| (self.owner.clone(), self.repo.clone()))
    }
    fn github_writer(&self) -> Option<crate::session_launch::GithubWriter> {
        crate::session_launch::current_github_writer(self.repo_path())
    }
    fn stdout(&mut self) -> &mut dyn io::Write {
        &mut self.stdout
    }
    fn stderr(&mut self) -> &mut dyn io::Write {
        &mut self.stderr
    }
    fn read_stdin(&mut self) -> io::Result<String> {
        let mut buffer = String::new();
        std::io::Read::read_to_string(&mut io::stdin(), &mut buffer)?;
        Ok(buffer)
    }
    fn read_file(&self, path: &str) -> io::Result<String> {
        fs::read_to_string(path)
    }
    fn create_issue_in_repo(
        &mut self,
        owner: &str,
        repo: &str,
        title: &str,
        body: &str,
        labels: &[String],
    ) -> io::Result<IssueSnapshot> {
        let client = (self.client_factory)(owner, repo).map_err(api_to_io)?;
        client.create_issue(title, body, labels).map_err(api_to_io)
    }
    fn fetch_linked_prs(&mut self, number: IssueNumber) -> io::Result<Vec<LinkedPrSummary>> {
        crate::cli::issue::fetch_linked_prs_via_gh(&self.owner, &self.repo, number)
    }
    fn fetch_current_pr(&mut self) -> io::Result<Option<PrStatus>> {
        crate::cli::pr::fetch_current_pr_via_gh(&self.repo_path)
    }

    fn fetch_completion_pr_candidates(
        &mut self,
        number: Option<u64>,
    ) -> io::Result<Vec<crate::cli::CompletionPrCandidate>> {
        crate::cli::pr::fetch_completion_pr_candidates_via_gh(&self.repo_path, number)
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
        crate::cli::pr::edit_or_create_repo_guard(&self.owner, &self.repo)?;
        let request = PrCreateCall {
            base: base.to_string(),
            head: head.map(ToOwned::to_owned),
            title: title.to_string(),
            body: body.to_string(),
            labels: labels.to_vec(),
            draft,
        };
        let created = crate::cli::pr::create_pr_via_gh(
            &format!("{}/{}", self.owner, self.repo),
            &self.repo_path,
            &request,
        )?;
        gwt_git::pr_status::forget_open_pr_list(&self.repo_path);
        Ok(created)
    }
    fn fetch_ci_delivery_snapshot(
        &mut self,
        base: &str,
        head: &str,
    ) -> io::Result<crate::cli::pr::ci_delivery::CiSnapshot> {
        crate::cli::pr::ci_delivery::fetch(
            &self.repo_path,
            &format!("{}/{}", self.owner, self.repo),
            base,
            head,
        )
    }
    fn compare_pr_head(
        &mut self,
        base: &str,
        head: Option<&str>,
        verified: Option<&str>,
    ) -> io::Result<Option<crate::cli::pr::head_check::HeadCheck>> {
        let verified = verified.ok_or_else(|| io::Error::other("Ready PR refused: no verified HEAD exists. Register verify.plan and execute verify.run before retrying pr.create."))?;
        // Managed callers already hold the execution/verification dispatch
        // guard. Legacy callers without an execution still need passing,
        // integrity-checked evidence, not just a SHA saved by a failed run.
        if crate::cli::execution_state::load(&self.repo_path)?.is_none() {
            let session = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV).unwrap_or_default();
            let evidence =
                crate::cli::verification_record::evaluate_evidence(&self.repo_path, &session, None);
            if evidence != crate::cli::verification_record::EvidenceStatus::Fresh {
                return Err(io::Error::other(format!("Ready PR refused: {}. Register verify.plan and execute verify.run before retrying pr.create.", evidence.describe())));
            }
        }
        self.inspect_pr_head(base, head, verified)
    }

    fn inspect_pr_head(
        &mut self,
        base: &str,
        head: Option<&str>,
        verified: &str,
    ) -> io::Result<Option<crate::cli::pr::head_check::HeadCheck>> {
        let current;
        let head = match head {
            Some(head) => head,
            None => {
                let output = gwt_core::process::hidden_command("git")
                    .args(["branch", "--show-current"])
                    .current_dir(&self.repo_path)
                    .output()?;
                current = String::from_utf8_lossy(&output.stdout).trim().to_string();
                current.as_str()
            }
        };
        let (owner, branch) = head.split_once(':').unwrap_or((&self.owner, head));
        let base_remote = preferred_pr_remote_url(
            &self.repo_path,
            &format!("https://github.com/{}/{}.git", self.owner, self.repo),
        )?;
        let check = if owner == self.owner {
            crate::cli::pr::head_check::compare(
                &self.repo_path,
                &base_remote,
                branch,
                base,
                verified,
            )?
        } else {
            let head_remote = crate::cli::pr::resolve_pr_fork_url_via_gh(
                &format!("{}/{}", self.owner, self.repo),
                &self.repo_path,
                owner,
            )?;
            let head_remote = preferred_pr_remote_url(&self.repo_path, &head_remote)?;
            crate::cli::pr::head_check::compare_remotes(
                &self.repo_path,
                &head_remote,
                &base_remote,
                branch,
                base,
                verified,
            )?
        };
        Ok(Some(check))
    }
    fn fetch_pr_head_sha(&mut self, number: u64) -> io::Result<Option<String>> {
        crate::cli::pr::fetch_pr_head_sha_via_gh(
            &format!("{}/{}", self.owner, self.repo),
            &self.repo_path,
            number,
        )
    }
    fn fetch_pr_head(&mut self, number: u64) -> io::Result<crate::cli::pr::PrHeadRead> {
        crate::cli::pr::fetch_pr_head_via_gh(
            &format!("{}/{}", self.owner, self.repo),
            &self.repo_path,
            number,
        )
    }
    fn merged_required_ci_passed(&mut self, number: u64, reviewed_sha: &str) -> Result<(), String> {
        let (owner, repo) = self
            .github_repository()
            .map_err(|error| error.to_string())?;
        crate::scheduler_review::merged_required_ci_passed(
            &self.repo_path,
            &format!("{owner}/{repo}"),
            number,
            reviewed_sha,
        )
    }
    fn fetch_completion_pr(
        &mut self,
        number: u64,
    ) -> io::Result<gwt_git::pr_status::PrCompletionSnapshot> {
        self.github_repository()?;
        let repository = format!("github.com/{}/{}", self.owner, self.repo);
        gwt_git::pr_status::fetch_pr_completion_snapshot_in_repository(
            &self.repo_path,
            &repository,
            number,
        )
        .map_err(io::Error::other)
    }
    fn enable_pr_auto_merge(
        &mut self,
        number: u64,
        reviewed_head_sha: &str,
    ) -> io::Result<serde_json::Value> {
        use gwt_git::pr_status::{self, PrAutoMergeRemoteState};
        self.github_repository()?;
        let repository = format!("github.com/{}/{}", self.owner, self.repo);
        let remote = pr_status::fetch_pr_auto_merge_remote_state_in_repository(
            &self.repo_path,
            &repository,
            number,
        )
        .ok_or_else(|| {
            io::Error::other("auto-merge remote state is unknown; no mutation attempted")
        })?;
        let outcome = pr_status::arm_pr_auto_merge_in_repository(
            &self.repo_path,
            &repository,
            number,
            reviewed_head_sha,
            &remote,
        );
        if !outcome.is_success() {
            return Err(io::Error::other(format!(
                "auto-merge failed: {outcome:?}; inspect remote state before retrying. If this scoped route is unavailable, human merge required: repository automation may exclude external forks or fail to start"
            )));
        }
        match pr_status::fetch_pr_auto_merge_remote_state_in_repository(&self.repo_path, &repository, number) {
            Some(PrAutoMergeRemoteState::Open { head_sha, auto_merge_requested: true })
                if head_sha == reviewed_head_sha =>
                Ok(serde_json::json!({"number":number,"reviewed_head_sha":head_sha,"auto_merge_enabled":true,"state":"OPEN"})),
            Some(PrAutoMergeRemoteState::Merged { head_sha }) if head_sha == reviewed_head_sha =>
                Ok(serde_json::json!({"number":number,"reviewed_head_sha":head_sha,"auto_merge_enabled":false,"state":"MERGED"})),
            _ => Err(io::Error::other("auto-merge result is unconfirmed or head changed; inspect the remote PR before retrying")),
        }
    }
    fn hidden_in_change(
        &mut self,
        base: &str,
        head: &str,
    ) -> io::Result<gwt_core::hidden_text::HiddenInChange> {
        let remote = preferred_pr_remote_url(
            &self.repo_path,
            &format!("https://github.com/{}/{}.git", self.owner, self.repo),
        )?;
        crate::cli::pr::head_check::hidden_in(&self.repo_path, &remote, base, head)
    }
    fn hidden_in_pr(
        &mut self,
        number: u64,
    ) -> io::Result<(String, gwt_core::hidden_text::HiddenInChange)> {
        let pr = self.fetch_completion_pr(number)?;
        let hidden = self.hidden_in_change(&pr.inventory.base_ref_name, &pr.head_sha)?;
        Ok((pr.inventory.head_ref_name, hidden))
    }
    fn fetch_auto_merge_pr(
        &mut self,
        number: u64,
    ) -> io::Result<gwt_git::pr_status::PrCompletionSnapshot> {
        self.github_repository()?;
        let repository = format!("github.com/{}/{}", self.owner, self.repo);
        gwt_git::pr_status::fetch_pr_completion_snapshot_in_repository(
            &self.repo_path,
            &repository,
            number,
        )
        .map_err(io::Error::other)
    }
    fn edit_pr(
        &mut self,
        number: u64,
        base: Option<&str>,
        title: Option<&str>,
        body: Option<&str>,
        add_labels: &[String],
    ) -> io::Result<PrStatus> {
        crate::cli::pr::edit_or_create_repo_guard(&self.owner, &self.repo)?;
        crate::cli::pr::edit_pr_via_gh(
            &format!("{}/{}", self.owner, self.repo),
            &self.repo_path,
            number,
            base,
            title,
            body,
            add_labels,
        )
    }
    fn close_pr(&mut self, number: u64, comment: Option<&str>) -> io::Result<PrStatus> {
        crate::cli::pr::edit_or_create_repo_guard(&self.owner, &self.repo)?;
        crate::cli::pr::close_pr_via_gh(
            &format!("{}/{}", self.owner, self.repo),
            &self.repo_path,
            number,
            comment,
        )
    }
    fn fetch_pr(&mut self, number: u64) -> io::Result<PrStatus> {
        let repo_slug = format!("{}/{}", self.owner, self.repo);
        gwt_git::pr_status::fetch_pr_status(&repo_slug, number).map_err(|error| {
            if crate::cli::pr::number_is_issue_via_gh(&repo_slug, &self.repo_path, number) {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "Issue #{number} is an issue, not a pull request. Use `issue.view` instead."
                    ),
                )
            } else {
                io::Error::other(error.to_string())
            }
        })
    }
    fn fetch_pr_quarantine_context(
        &mut self,
        number: u64,
    ) -> io::Result<crate::cli::pr::PrQuarantineContext> {
        crate::cli::pr::fetch_pr_quarantine_context_via_gh(
            &self.owner,
            &self.repo,
            &self.repo_path,
            number,
        )
    }
    fn list_open_prs(
        &mut self,
        options: &gwt_git::PrInventoryOptions,
    ) -> io::Result<gwt_git::PrInventoryRead> {
        // Issue #3868: the per-PR history lives in the machine-local project
        // dir so `unchanged_cycles` and held classes survive between resident
        // PM cycles, whichever worktree the PM reads from. Issue #3891: the
        // snapshot cache sits next to it for the same reason — every PM and
        // agent on this machine shares one fetch per TTL.
        let project_dir = gwt_core::paths::gwt_project_dir_for_repo_path(&self.repo_path);
        let history_path = project_dir.join(gwt_git::PR_INVENTORY_HISTORY_FILE);
        let cache_path = project_dir.join(gwt_git::PR_INVENTORY_CACHE_FILE);
        let settings =
            gwt_config::Settings::load_from_path(&gwt_core::paths::gwt_home().join("config.toml"))
                .unwrap_or_default();
        let options = gwt_git::PrInventoryOptions {
            cache_ttl_secs: settings.pr_inventory.cache_ttl_secs,
            checks_refresh_secs: settings.pr_inventory.checks_refresh_secs,
            ..options.clone()
        };
        gwt_git::fetch_pr_inventory_tracked(&self.repo_path, &history_path, &cache_path, &options)
            .map_err(|err| io::Error::other(err.to_string()))
    }
    fn probe_github_rate_limit(&mut self) -> io::Result<String> {
        crate::cli::pr::probe_github_rate_limit_via_gh(&self.repo_path)
    }
    fn mark_pr_ready(&mut self, number: u64) -> io::Result<PrStatus> {
        crate::cli::pr::edit_or_create_repo_guard(&self.owner, &self.repo)?;
        crate::cli::pr::mark_pr_ready_via_gh(
            &format!("{}/{}", self.owner, self.repo),
            &self.repo_path,
            number,
        )
    }
    fn convert_pr_to_draft(&mut self, number: u64) -> io::Result<PrStatus> {
        crate::cli::pr::edit_or_create_repo_guard(&self.owner, &self.repo)?;
        crate::cli::pr::convert_pr_to_draft_via_gh(
            &format!("{}/{}", self.owner, self.repo),
            &self.repo_path,
            number,
        )
    }
    fn update_pr_branch(
        &mut self,
        number: u64,
    ) -> io::Result<crate::cli::pr::types::PrUpdateBranchResult> {
        crate::cli::pr::edit_or_create_repo_guard(&self.owner, &self.repo)?;
        crate::cli::pr::update_pr_branch_via_gh(
            &format!("{}/{}", self.owner, self.repo),
            &self.repo_path,
            number,
        )
    }
    fn comment_on_pr(&mut self, number: u64, body: &str) -> io::Result<()> {
        crate::cli::pr::comment_on_pr_via_gh(
            &format!("{}/{}", self.owner, self.repo),
            &self.repo_path,
            number,
            body,
        )
    }
    fn fetch_pr_reviews(&mut self, number: u64) -> io::Result<Vec<PrReview>> {
        crate::cli::pr::fetch_pr_reviews_via_gh(&self.owner, &self.repo, number)
    }
    fn fetch_pr_review_threads(&mut self, number: u64) -> io::Result<Vec<PrReviewThread>> {
        crate::cli::pr::fetch_pr_review_threads_via_gh(&self.owner, &self.repo, number)
    }
    fn reply_and_resolve_pr_review_threads(
        &mut self,
        number: u64,
        body: &str,
        thread_id: Option<&str>,
    ) -> io::Result<usize> {
        crate::cli::pr::reply_and_resolve_pr_review_threads_via_gh(
            &self.owner,
            &self.repo,
            number,
            body,
            thread_id,
        )
    }
    fn fetch_pr_checks(&mut self, number: u64) -> io::Result<PrChecksSummary> {
        crate::cli::pr::fetch_pr_checks_via_gh(
            &format!("{}/{}", self.owner, self.repo),
            &self.repo_path,
            number,
        )
    }
    fn fetch_actions_run_log(&mut self, run_id: u64) -> io::Result<String> {
        crate::cli::actions::fetch_actions_run_log_via_gh(
            &self.owner,
            &self.repo,
            &self.repo_path,
            run_id,
        )
    }
    fn fetch_actions_job_log(&mut self, job_id: u64) -> io::Result<String> {
        crate::cli::actions::fetch_actions_job_log_via_gh(
            &self.owner,
            &self.repo,
            &self.repo_path,
            job_id,
        )
    }
    fn rerun_actions(&mut self, target: crate::cli::ActionsRerunTarget) -> io::Result<String> {
        crate::cli::pr::edit_or_create_repo_guard(&self.owner, &self.repo)?;
        crate::cli::actions::rerun_actions_via_gh(&self.owner, &self.repo, &self.repo_path, &target)
    }

    fn github_repository(&self) -> io::Result<(String, String)> {
        let identity = gwt_core::repo_hash::detect_repo_identity(&self.repo_path)
            .ok_or_else(|| io::Error::other("project repository identity is unavailable"))?;
        let expected = gwt_core::repo_hash::compute_repo_hash(&format!(
            "https://github.com/{}/{}",
            self.owner, self.repo
        ));
        if identity.hash != expected {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied,"PM settings operations require the project's canonical GitHub repository; repository overrides cannot select another target"));
        }
        Ok((self.owner.clone(), self.repo.clone()))
    }
    fn pm_settings_snapshot(
        &mut self,
        operation: &str,
        params: &serde_json::Value,
    ) -> io::Result<serde_json::Value> {
        self.github_repository()?;
        self.client
            .resolve()
            .map_err(api_to_io)?
            .pm_settings_snapshot(operation, params)
            .map_err(api_to_io)
    }
    fn pm_settings_mutate(
        &mut self,
        operation: &str,
        params: &serde_json::Value,
        before: &serde_json::Value,
    ) -> io::Result<serde_json::Value> {
        self.github_repository()?;
        self.client
            .resolve()
            .map_err(api_to_io)?
            .pm_settings_mutate(operation, params, before)
            .map_err(api_to_io)
    }
    fn create_github_discussion(
        &mut self,
        category: &str,
        title: &str,
        body: &str,
    ) -> io::Result<gwt_github::client::http::CreatedDiscussion> {
        self.github_repository()?;
        self.client
            .resolve()
            .map_err(api_to_io)?
            .create_github_discussion(category, title, body)
            .map_err(api_to_io)
    }
    fn required_status_checks(&mut self, branch: &str) -> io::Result<serde_json::Value> {
        self.github_repository()?;
        self.client
            .resolve()
            .map_err(api_to_io)?
            .required_status_checks(branch)
            .map_err(api_to_io)
    }
    fn update_required_status_checks(
        &mut self,
        branch: &str,
        settings: &serde_json::Value,
    ) -> io::Result<serde_json::Value> {
        self.github_repository()?;
        self.client
            .resolve()
            .map_err(api_to_io)?
            .update_required_status_checks(branch, settings)
            .map_err(api_to_io)
    }
    fn dispatch_actions(&mut self, call: crate::cli::ActionsDispatchCall) -> io::Result<String> {
        use gwt_config::Settings;
        crate::cli::actions::validate_dispatch_call(&call)
            .map_err(|_| io::Error::other("invalid workflow dispatch selector or ref"))?;
        crate::cli::pr::edit_or_create_repo_guard(&self.owner, &self.repo)?;
        let config_path = gwt_core::paths::gwt_home().join("config.toml");
        let settings = if config_path.exists() {
            Settings::load_from_path(&config_path)
                .map_err(|_| io::Error::other("cannot read allowed_workflows from config.toml"))?
        } else {
            Settings::default()
        };
        let repo_key = format!("{}/{}", self.owner, self.repo);
        let allowed = settings
            .allowed_workflows
            .get(&repo_key)
            .filter(|names| !names.is_empty())
            .ok_or_else(|| {
                io::Error::other(
                    "workflow dispatch denied: configure allowed_workflows for this repository",
                )
            })?;
        let filename = if call.workflow.parse::<u64>().is_ok() {
            let path = self
                .client
                .resolve()
                .map_err(api_to_io)?
                .workflow_path(&call.workflow)
                .map_err(api_to_io)?;
            path.strip_prefix(".github/workflows/")
                .filter(|name| crate::cli::actions::is_workflow_filename(name))
                .ok_or_else(|| io::Error::other("workflow ID does not resolve to a workflow file"))?
                .to_string()
        } else {
            call.workflow.clone()
        };
        if self.owner.eq_ignore_ascii_case("akiojin")
            && self.repo.eq_ignore_ascii_case("gwt")
            && filename == super::super::actions::diagnostic::WORKFLOW
        {
            return Err(io::Error::other(
                "use actions.diagnostic.request to reserve the fixed diagnostic profile",
            ));
        }
        if !allowed.contains(&filename) {
            return Err(io::Error::other(format!(
                "workflow dispatch denied: filename is not in allowed_workflows for this repository; allowed filenames: {}",
                allowed.iter().filter(|name| crate::cli::actions::is_workflow_filename(name)).cloned().collect::<Vec<_>>().join(", ")
            )));
        }
        if !gwt_core::paths::resolve_current_worktree_root(&self.repo_path)
            .join(".github/workflows")
            .join(&filename)
            .is_file()
        {
            return Err(io::Error::other(
                "workflow file does not exist in checkout .github/workflows",
            ));
        }
        let client = self.client.resolve().map_err(api_to_io)?;
        let definition = client
            .workflow_definition(&filename, &call.git_ref)
            .map_err(api_to_io)?;
        crate::cli::actions::validate_dispatch_inputs(&definition, &call.inputs)?;
        client
            .dispatch_workflow(&filename, &call.git_ref, &call.inputs)
            .map_err(api_to_io)?;
        Ok("workflow dispatch requested".into())
    }

    fn diagnostic_workflow_context(&mut self) -> io::Result<serde_json::Value> {
        self.github_repository()?;
        self.client
            .resolve()
            .map_err(|_| super::super::actions::diagnostic::unavailable())?
            .diagnostic_workflow_context()
            .map_err(|_| super::super::actions::diagnostic::unavailable())
    }
    fn diagnostic_run_snapshot(&mut self, run_id: u64) -> io::Result<serde_json::Value> {
        self.github_repository()?;
        self.client
            .resolve()
            .map_err(|_| super::super::actions::diagnostic::unavailable())?
            .diagnostic_run_snapshot(run_id)
            .map_err(|_| super::super::actions::diagnostic::unavailable())
    }
    fn diagnostic_artifact(&mut self, run_id: u64, artifact_id: u64) -> io::Result<Vec<u8>> {
        self.github_repository()?;
        self.client
            .resolve()
            .map_err(|_| super::super::actions::diagnostic::unavailable())?
            .diagnostic_artifact(run_id, artifact_id)
            .map_err(|_| super::super::actions::diagnostic::unavailable())
    }
    fn dispatch_diagnostic_workflow(
        &mut self,
        git_ref: &str,
        inputs: &serde_json::Map<String, serde_json::Value>,
    ) -> io::Result<gwt_github::client::http::DiagnosticDispatchAck> {
        self.github_repository()?;
        self.client
            .resolve()
            .map_err(|_| super::super::actions::diagnostic::unavailable())?
            .dispatch_diagnostic_workflow(git_ref, inputs)
            .map_err(|_| super::super::actions::diagnostic::unavailable())
    }
    fn cancel_actions(&mut self, run_id: u64) -> io::Result<String> {
        crate::cli::pr::edit_or_create_repo_guard(&self.owner, &self.repo)?;
        crate::cli::actions::cancel_actions_via_gh(&self.owner, &self.repo, &self.repo_path, run_id)
    }
    fn fetch_queued_actions(&mut self) -> io::Result<String> {
        crate::cli::actions::fetch_queued_actions_via_gh(&self.owner, &self.repo, &self.repo_path)
    }
    fn run_internal_command(
        &mut self,
        args: &[String],
        stdin: &str,
    ) -> io::Result<InternalCommandOutput> {
        let current_exe = std::env::current_exe()?;
        let current_exe = dunce::canonicalize(&current_exe).unwrap_or_else(|_| current_exe.clone());
        let mut child = gwt_core::process::hidden_command(current_exe)
            .args(args.iter().skip(1))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .current_dir(&self.repo_path)
            .spawn()?;

        if let Some(mut child_stdin) = child.stdin.take() {
            io::Write::write_all(&mut child_stdin, stdin.as_bytes())?;
        }

        let output = child.wait_with_output()?;
        Ok(InternalCommandOutput {
            status: output.status.code().unwrap_or(1),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

fn api_to_io(err: gwt_github::client::ApiError) -> io::Error {
    io::Error::other(err.to_string())
}

fn preferred_pr_remote_url(repo_path: &Path, canonical_url: &str) -> io::Result<String> {
    let output = gwt_core::process::hidden_command("git")
        .args(["remote", "-v"])
        .current_dir(repo_path)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "Failed to inspect configured PR remotes: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let remotes = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let (name, url) = (parts.next()?, parts.next()?);
            (parts.next()? == "(fetch)").then(|| (name.to_string(), url.to_string()))
        })
        .collect::<Vec<_>>();
    Ok(select_pr_remote_url(canonical_url, &remotes))
}

fn select_pr_remote_url(canonical_url: &str, remotes: &[(String, String)]) -> String {
    let Some((owner, repo)) = crate::cli::pr::parse_pr_remote_url(canonical_url) else {
        return canonical_url.to_string();
    };
    let matches_target = |(_, url): &&(String, String)| {
        crate::cli::pr::parse_pr_remote_url(url).is_some_and(|(remote_owner, remote_repo)| {
            owner.eq_ignore_ascii_case(&remote_owner) && repo.eq_ignore_ascii_case(&remote_repo)
        })
    };
    remotes
        .iter()
        .find(|remote| remote.0 == "origin" && matches_target(remote))
        .or_else(|| remotes.iter().find(matches_target))
        .map(|(_, url)| url.clone())
        .unwrap_or_else(|| canonical_url.to_string())
}

#[cfg(test)]
mod runtime_factory_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn pr_head_remote_selection_preserves_matching_origin_ssh_transport() {
        let remotes = vec![
            (
                "mirror".to_string(),
                "https://github.com/upstream/project.git".to_string(),
            ),
            (
                "origin".to_string(),
                "ssh://git@github.com/upstream/project.git".to_string(),
            ),
        ];
        assert_eq!(
            select_pr_remote_url("https://github.com/upstream/project.git", &remotes),
            "ssh://git@github.com/upstream/project.git"
        );
    }

    #[test]
    fn pr_head_remote_selection_uses_exact_resolved_fork_identity() {
        let remotes = vec![
            (
                "origin".to_string(),
                "git@github.com:upstream/project.git".to_string(),
            ),
            (
                "fork".to_string(),
                "git@github.com:contributor/renamed-fork.git".to_string(),
            ),
        ];
        assert_eq!(
            select_pr_remote_url("https://github.com/contributor/renamed-fork.git", &remotes),
            "git@github.com:contributor/renamed-fork.git"
        );
        assert_eq!(
            select_pr_remote_url("https://github.com/contributor/project.git", &remotes),
            "https://github.com/contributor/project.git"
        );
    }

    #[test]
    fn issue_4979_failed_unmanaged_verification_cannot_supply_a_ready_head() {
        use crate::cli::verification_record as verification;
        use gwt_core::test_support::ScopedEnvOverride;
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "failed-head-session");
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(&repo);
        let commands = vec!["git --invalid-verification-command".to_string()];
        verification::save_plan(
            &repo,
            &verification::VerificationPlanRecord::from(verification::VerificationPlanData {
                format_version: Some(1),
                session_id: "failed-head-session".to_string(),
                owner_number: None,
                execution_binding: None,
                commands: commands.clone(),
                derived: false,
                surfaces: Vec::new(),
                generated_outputs: Vec::new(),
                quarantines: Vec::new(),
                worktree_fingerprint: String::new(),
                created_at: gwt_core::timestamp::UtcTimestamp::now(),
                content_hash: String::new(),
            }),
        )
        .unwrap();
        let (record, _) =
            verification::run_verification(&repo, "failed-head-session", &commands).unwrap();
        assert!(!record.all_passed);
        let mut env = DefaultCliEnv::new("fixture", "repo", repo);
        // This invalid ref also proves evidence is checked before any remote IO.
        let error = env
            .compare_pr_head(
                "develop",
                Some("invalid..branch"),
                record.verified_head.as_deref(),
            )
            .unwrap_err();
        assert!(
            error.to_string().contains("verification") && error.to_string().contains("failing"),
            "{error}"
        );
    }
    #[test]
    fn runtime_factory_override_cli_rejects_partial_and_reaches_loopback() {
        use gwt_core::test_support::{ScopedEnvOverride, ScopedEnvVar};
        use std::io::{Read, Write};

        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = ScopedEnvOverride::set("GH_TOKEN", "fixture-only-token");
        // test-hygiene: allow-process-env #4072 reqwest reads the proxy bypass list from the process environment
        let _no_proxy = ScopedEnvVar::set("NO_PROXY", "127.0.0.1,localhost");
        // test-hygiene: allow-process-env #4072 reqwest reads the proxy bypass list from the process environment
        let _no_proxy_lower = ScopedEnvVar::set("no_proxy", "127.0.0.1,localhost");
        let _mode = ScopedEnvOverride::set("GWT_OWNER_GITHUB_TEST_MODE", "loopback-v1");
        let _rest = ScopedEnvOverride::unset("GWT_OWNER_GITHUB_REST_BASE");
        let _graphql = ScopedEnvOverride::unset("GWT_OWNER_GITHUB_GRAPHQL_URL");
        let _owner_token = ScopedEnvOverride::unset("GWT_OWNER_GITHUB_TOKEN");
        let repo = tempfile::tempdir().expect("repo");
        let env = DefaultCliEnv::new("fixture", "repo", repo.path().to_path_buf());
        // Check construction first: the old factory must fail this assertion
        // before this test is allowed to issue any HTTP request.
        assert!(matches!(
            (env.client_factory)("fixture", "repo"),
            Err(gwt_github::client::ApiError::TestOverrideRejected { .. })
        ));

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("loopback");
        let base = format!("http://{}", listener.local_addr().unwrap());
        let _rest = ScopedEnvOverride::set("GWT_OWNER_GITHUB_REST_BASE", &base);
        let _graphql =
            ScopedEnvOverride::set("GWT_OWNER_GITHUB_GRAPHQL_URL", format!("{base}/graphql"));
        let _owner_token = ScopedEnvOverride::set("GWT_OWNER_GITHUB_TOKEN", "loopback-token");
        if !cfg!(debug_assertions) {
            assert!(matches!(
                (env.client_factory)("fixture", "repo"),
                Err(gwt_github::client::ApiError::TestOverrideRejected { .. })
            ));
            return;
        }
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept loopback");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut bytes = [0; 1024];
                let count = stream.read(&mut bytes).expect("request");
                assert_ne!(count, 0, "complete request headers");
                request.extend_from_slice(&bytes[..count]);
            }
            let request = String::from_utf8(request).expect("ASCII headers");
            stream
                .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                .unwrap();
            request
        });
        let env = DefaultCliEnv::new("fixture", "repo", repo.path().to_path_buf());
        env.client()
            .delete_comment(gwt_github::client::CommentId(42))
            .expect("local mutation");
        let request = server.join().expect("server");
        assert!(request.starts_with("DELETE /repos/fixture/repo/issues/comments/42 "));
        assert!(request
            .to_ascii_lowercase()
            .contains("authorization: bearer loopback-token"));
    }
}
