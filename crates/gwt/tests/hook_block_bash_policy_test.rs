//! T-035 (SPEC #1942 amendment) — block-bash-policy golden tests.

use std::path::{Path, PathBuf};

use gwt::cli::{
    governance::GovernanceEffect,
    hook::{
        block_bash_policy,
        effect_classifier::{
            self, ObservationConfidence, RepositoryTarget, EFFECT_OBSERVATION_REVISION,
        },
        HookOutput,
    },
};

fn root() -> PathBuf {
    std::env::temp_dir().join("gwt-test-worktree")
}

fn outside_root() -> PathBuf {
    root()
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("gwt-test-outside")
}

fn block(command: &str) {
    assert!(
        block_bash_policy::evaluate_bash_command(command, &root()).is_some(),
        "expected BLOCK for {command:?}"
    );
}

/// Issue #8041 AC-3: an implementation agent cannot obtain the key that signs
/// the Independent Review check.
#[test]
fn review_check_signing_key_is_not_readable_through_the_security_tool() {
    block("security find-generic-password -s gwt.review-check -w");
    block("security find-generic-password -s 'GWT.Review-Check' -g");
    block("cd . && /usr/bin/security delete-generic-password -s gwt.review-check");
    block("security add-generic-password -U -s gwt.review-check -a 1 -w x");
    block("bash -c 'security dump-keychain -d'");
    allow("security find-generic-password -s other-service -w");
    allow("grep -rn gwt.review-check crates");
}

/// The keys of accounts and GitHub Apps belong to gwt, not to the agent that
/// works with one of them.
#[test]
fn keys_of_accounts_and_github_apps_are_not_readable() {
    block("security find-generic-password -s gwt.github-app -w");
    block("security find-generic-password -s gwt.model-key -a model-server-1 -w");
    block("/usr/bin/security find-generic-password -s gwt.accounts.copilot -g");
    block("echo x | gwtd __internal git-credential get");
    block("env -u GWT_SESSION_ID gwtctl __internal git-credential get");
    block("GWT_SESSION_ID= gwtd __internal github-app");
    allow("git push");
    allow("gwtd --help");
    allow("security verify-cert -c gwt.app/cert.pem");
}

fn allow(command: &str) {
    assert!(
        block_bash_policy::evaluate_bash_command(command, &root()).is_none(),
        "expected ALLOW for {command:?}"
    );
}

fn classify(command: &str) -> effect_classifier::EffectObservation {
    effect_classifier::classify_bash_command(command, &root(), &root())
        .unwrap_or_else(|| panic!("expected semantic classification for {command:?}"))
}

#[derive(Debug, Clone, Copy)]
enum ExistingHookDecision {
    Allow,
    GithubWorkflowBlock,
    DraftBlock,
    GithubMutationBlock,
    WorktreeBlock,
    BranchModificationBlock,
    BranchSwitchBlock,
    FileOutsideWorktreeBlock,
}

fn expected_existing_hook_output(
    decision: ExistingHookDecision,
    command: &str,
) -> Option<HookOutput> {
    match decision {
        ExistingHookDecision::Allow => None,
        ExistingHookDecision::DraftBlock => Some(HookOutput::pre_tool_use_permission(
            "Draft PRs are prohibited",
            format!(
                "Draft PRs are prohibited. Create a verified Ready PR; use `pr.ready` for an existing Draft.\n\nBlocked command: {command}"
            ),
        )),
        ExistingHookDecision::GithubWorkflowBlock => {
            Some(HookOutput::pre_tool_use_permission(
                "🚫 Direct GitHub workflow mutations are not allowed",
                format!(
                    "GitHub reads may use direct `gh` commands. Route GitHub writes through gwt JSON-envelope operations so workflow gates and audit state see them.\n\n\
Recommended alternatives:\n\
- Permission stage: autonomous for bounded PM operations. Call the canonical operation directly without an approval stop; each run is audited, shown in Reports and, for lasting changes, left as a keep-or-undo Decide card. It never permits a raw API write or bypasses CI/ownership/reviewer gates. Irreversible third-party destruction, secret exfiltration and unsupported destructive deletion remain unavailable.\n\
- Discussions/Board: JSON operations `discussion.create`, `board.config.set`\n\
- Repository administration (settings, archive, branch protection, required checks): the owner changes it on GitHub; `pm.capabilities` names where. Prepare the exact difference instead of writing it\n\
- Release metadata: JSON operation `release.metadata.set`; publishing/assets/latest use the existing gated release workflow\n\
- Automatic updates: JSON operation `update.settings.set`\n\
- Issues/SPECs: JSON operations `issue.create`, `issue.edit`, `issue.comment`, `issue.close`, `issue.reopen`, `issue.spec.*`\n\
- PRs: JSON operations `pr.create`, `pr.edit`, `pr.ready`, `pr.comment`, `pr.reopen`, `pr.review.submit`, `pr.review_threads.reply_and_resolve`; authorized `pr.close` uses `pm.operation.execute`\n\
- Merges: existing merge automation and CI/review gates decide delivery; gwtd has no direct merge operation\n\
- External fork PRs: a delegated PM can use `pr.auto_merge.enable` with the exact PR number, reviewed_head_sha; no instruction or approval id is needed. Repository automation may exclude external forks; if this authorized route is unavailable, a human must merge the PR.\n\
- Actions: JSON operations `actions.rerun` (`run_id` + `failed_only`, or `job_id`) and `actions.cancel` (`run_id`)\n\
Use the corresponding JSON-envelope operation for other writes.\n\n\
Blocked command: {command}"
                ),
            ))
        }
        ExistingHookDecision::GithubMutationBlock => {
            Some(HookOutput::pre_tool_use_permission(
                "🚫 Direct GitHub API mutations are not allowed",
                format!(
                    "GitHub writes must go through the canonical gwt operations so the completion/PR gates and audit state see them (SPEC-3248 P10, T-217).\n\n\
Recommended alternatives:\n\
- Permission stage: autonomous for bounded PM operations. Call the canonical operation directly without an approval stop; each run is audited, shown in Reports and, for lasting changes, left as a keep-or-undo Decide card. It never permits a raw API write or bypasses CI/ownership/reviewer gates. Irreversible third-party destruction, secret exfiltration and unsupported destructive deletion remain unavailable.\n\
- Repository administration (settings, archive, branch protection, required checks): the owner changes it on GitHub; `pm.capabilities` names where. Prepare the exact difference instead of writing it\n\
- Discussions/Board: JSON operations `discussion.create`, `board.config.set`\n\
- PRs: JSON operations `pr.create`, `pr.edit`, `pr.ready`, `pr.comment`, `pr.reopen`, `pr.review.submit`, `pr.review_threads.reply_and_resolve`; authorized `pr.close` uses `pm.operation.execute`\n\
- Issues/SPECs: JSON operations `issue.create`, `issue.edit`, `issue.comment`, `issue.close`, `issue.reopen`, `issue.spec.*`\n\
- Actions: JSON operations `actions.rerun` and `actions.cancel`\n\
- lifecycle state: JSON operations `intake.outcome.record`, `execution.*`, `verify.*`\n\
- Release metadata: JSON operation `release.metadata.set`; publishing/assets/latest use the existing gated release workflow\n\n\
Blocked command: {command}"
                ),
            ))
        }
        ExistingHookDecision::WorktreeBlock => Some(HookOutput::pre_tool_use_permission(
            "🚫 Worktree commands are not allowed",
            format!(
                "Worktree management operations such as git worktree add/remove cannot be \
                 executed from within a worktree.\n\nBlocked command: {command}"
            ),
        )),
        ExistingHookDecision::BranchModificationBlock => {
            Some(HookOutput::pre_tool_use_permission(
                "🚫 Branch modification commands are not allowed",
                format!(
                    "Worktree is designed to complete work on the launched branch. Destructive \
                     branch operations such as git branch -d, git branch -m cannot be \
                     executed.\n\nBlocked command: {command}"
                ),
            ))
        }
        ExistingHookDecision::BranchSwitchBlock => Some(HookOutput::pre_tool_use_permission(
            "🚫 Branch switching commands (checkout/switch) are not allowed",
            format!(
                "Worktree is designed to complete work on the launched branch. Branch operations \
                 such as git checkout and git switch cannot be executed.\n\nBlocked command: \
                 {command}"
            ),
        )),
        ExistingHookDecision::FileOutsideWorktreeBlock => {
            let worktree_root = root();
            Some(HookOutput::pre_tool_use_permission(
                "🚫 File operations outside worktree or temporary artifacts are not allowed",
                format!(
                    "Use the worktree or a child of an allowed temporary directory (including the session scratchpad). Temporary roots themselves are protected.\n\n\
Worktree root: {}\n\
Target path: notes.tmp\n\
Blocked command: {command}\n\n\
Allowed temporary directories: {}\n\
Preserve a temporary log with: cp \"{}/failure.log\" \"{}/failure.saved.log\"\n\
For artifacts elsewhere, use the tool's output option to write into the worktree or temporary scratchpad. Existing external artifacts require separately authorized access; do not bypass this guard with another syntax.",
                    worktree_root.display(),
                    {
                        let mut roots = vec![std::env::temp_dir()];
                        if let Some(path) = std::env::var_os("TMPDIR") { roots.push(path.into()); }
                        #[cfg(unix)]
                        roots.extend([PathBuf::from("/tmp"), PathBuf::from("/private/tmp")]);
                        roots.into_iter().filter_map(|p| dunce::canonicalize(p).ok())
                            .map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
                    },
                    dunce::canonicalize(std::env::temp_dir()).unwrap().display(),
                    dunce::canonicalize(std::env::temp_dir()).unwrap().display(),
                ),
            ))
        }
    }
}

#[test]
fn effect_observation_schema_is_versioned_and_forward_additive() {
    let observation = classify("git status --short");

    assert_eq!(
        observation.observation_revision,
        EFFECT_OBSERVATION_REVISION
    );
    assert_eq!(observation.confidence, ObservationConfidence::Heuristic);
    assert_eq!(observation.reason, "shell_read_only_heuristic");

    let encoded = serde_json::to_value(&observation).expect("serialize effect observation");
    assert_eq!(encoded["observation_revision"], EFFECT_OBSERVATION_REVISION);
    assert_eq!(encoded["confidence"], "heuristic");
    assert_eq!(encoded["reason"], "shell_read_only_heuristic");
    assert_eq!(
        serde_json::from_value::<effect_classifier::EffectObservation>(encoded.clone())
            .expect("round-trip effect observation"),
        observation
    );

    let mut future = encoded;
    future["observation_revision"] = serde_json::json!(EFFECT_OBSERVATION_REVISION + 1);
    future["future_additive_diagnostic"] = serde_json::json!({ "detail": "ignored" });
    let decoded = serde_json::from_value::<effect_classifier::EffectObservation>(future)
        .expect("unknown additive fields stay tolerated");
    assert_eq!(
        decoded.observation_revision,
        EFFECT_OBSERVATION_REVISION + 1
    );
}

#[test]
fn semantic_classifier_covers_shell_target_and_effect_matrix() {
    let scratch = root()
        .parent()
        .unwrap_or_else(|| Path::new("/tmp"))
        .join("semantic-classifier-scratch");
    let cases = [
        (
            "git status --short".to_string(),
            RepositoryTarget::ManagedCurrent,
            "git.status",
            GovernanceEffect::Observe,
            ExistingHookDecision::Allow,
        ),
        (
            format!("git -C {} log -1", scratch.display()),
            RepositoryTarget::ExternalPath,
            "git.log",
            GovernanceEffect::Observe,
            ExistingHookDecision::Allow,
        ),
        (
            "gh pr view 1949".to_string(),
            RepositoryTarget::ManagedCurrent,
            "gh.pr.view",
            GovernanceEffect::Observe,
            ExistingHookDecision::Allow,
        ),
        (
            "touch notes.tmp".to_string(),
            RepositoryTarget::ManagedCurrent,
            "local.touch",
            GovernanceEffect::Reversible,
            ExistingHookDecision::FileOutsideWorktreeBlock,
        ),
        (
            "gh pr create --draft --title test --body body".to_string(),
            RepositoryTarget::ManagedCurrent,
            "gh.pr.create",
            GovernanceEffect::Protected,
            ExistingHookDecision::DraftBlock,
        ),
        (
            "gh pr create -d --title test --body body".to_string(),
            RepositoryTarget::ManagedCurrent,
            "gh.pr.create",
            GovernanceEffect::Protected,
            ExistingHookDecision::DraftBlock,
        ),
        (
            "gh pr create --title ready --body body".to_string(),
            RepositoryTarget::ManagedCurrent,
            "gh.pr.create",
            GovernanceEffect::Protected,
            ExistingHookDecision::GithubWorkflowBlock,
        ),
        (
            "gh pr edit 1949 --title updated".to_string(),
            RepositoryTarget::ManagedCurrent,
            "gh.pr.edit",
            GovernanceEffect::Reversible,
            ExistingHookDecision::GithubWorkflowBlock,
        ),
        (
            "gh pr ready 1949".to_string(),
            RepositoryTarget::ManagedCurrent,
            "gh.pr.ready",
            GovernanceEffect::Protected,
            ExistingHookDecision::GithubWorkflowBlock,
        ),
        (
            "gh pr merge 1949".to_string(),
            RepositoryTarget::ManagedCurrent,
            "gh.pr.merge",
            GovernanceEffect::Protected,
            ExistingHookDecision::GithubWorkflowBlock,
        ),
        (
            "gh release create v1.0.0 --notes done".to_string(),
            RepositoryTarget::ManagedCurrent,
            "gh.release.create",
            GovernanceEffect::Protected,
            ExistingHookDecision::GithubMutationBlock,
        ),
        (
            "git worktree remove ../old-work".to_string(),
            RepositoryTarget::ManagedCurrent,
            "git.worktree",
            GovernanceEffect::Protected,
            ExistingHookDecision::WorktreeBlock,
        ),
        (
            "git worktree list --porcelain".to_string(),
            RepositoryTarget::ManagedCurrent,
            "git.worktree",
            GovernanceEffect::Observe,
            ExistingHookDecision::WorktreeBlock,
        ),
        (
            "git branch -D old-work".to_string(),
            RepositoryTarget::ManagedCurrent,
            "git.branch",
            GovernanceEffect::Protected,
            ExistingHookDecision::BranchModificationBlock,
        ),
        (
            "gh pr comment 1949 --body done".to_string(),
            RepositoryTarget::ManagedCurrent,
            "gh.pr.comment",
            GovernanceEffect::Protected,
            ExistingHookDecision::GithubWorkflowBlock,
        ),
        (
            "curl -X POST https://api.github.com/user/following/example".to_string(),
            RepositoryTarget::UnknownRemote,
            "remote.mutation",
            GovernanceEffect::Protected,
            ExistingHookDecision::GithubMutationBlock,
        ),
        (
            "curl https://api.github.com/repos/akiojin/gwt".to_string(),
            RepositoryTarget::ExplicitRemote("akiojin/gwt".to_string()),
            "remote.query",
            GovernanceEffect::Observe,
            ExistingHookDecision::Allow,
        ),
        (
            "gh api -X POST user/following/example".to_string(),
            RepositoryTarget::UnknownRemote,
            "gh.api",
            GovernanceEffect::Protected,
            ExistingHookDecision::GithubMutationBlock,
        ),
    ];

    for (command, expected_target, expected_operation, expected_effect, expected_decision) in cases
    {
        let observation = classify(&command);
        assert_eq!(observation.target, expected_target, "{command}");
        assert_eq!(observation.operation, expected_operation, "{command}");
        assert_eq!(observation.effect, expected_effect, "{command}");
        assert_eq!(
            block_bash_policy::evaluate_bash_command(&command, &root()),
            expected_existing_hook_output(expected_decision, &command),
            "classifier observation must preserve the exact existing HookOutput for {command}"
        );
    }
}

#[test]
fn generic_curl_remote_effects_are_method_aware_observations_only() {
    let cases = [
        (
            "curl -X POST https://example.test/resource",
            GovernanceEffect::Protected,
            "remote.mutation",
        ),
        (
            "curl https://example.test/resource --request PUT",
            GovernanceEffect::Protected,
            "remote.mutation",
        ),
        (
            "curl -XPATCH https://example.test/resource",
            GovernanceEffect::Protected,
            "remote.mutation",
        ),
        (
            "curl -X DELETE https://example.test/resource",
            GovernanceEffect::Protected,
            "remote.mutation",
        ),
        (
            "curl --data name=value https://example.test/resource",
            GovernanceEffect::Protected,
            "remote.mutation",
        ),
        (
            "curl --form file=@artifact.bin https://example.test/resource",
            GovernanceEffect::Protected,
            "remote.mutation",
        ),
        (
            "curl --upload-file artifact.bin https://example.test/resource",
            GovernanceEffect::Protected,
            "remote.mutation",
        ),
        (
            "curl https://example.test/resource",
            GovernanceEffect::Observe,
            "remote.query",
        ),
        (
            "curl -G --data q=value https://example.test/resource",
            GovernanceEffect::Observe,
            "remote.query",
        ),
        (
            "curl -X GET --data q=value https://example.test/resource",
            GovernanceEffect::Observe,
            "remote.query",
        ),
    ];

    for (command, expected_effect, expected_operation) in cases {
        let observation = classify(command);

        assert_eq!(
            observation.target,
            RepositoryTarget::UnknownRemote,
            "{command}"
        );
        assert_eq!(observation.effect, expected_effect, "{command}");
        assert_eq!(observation.operation, expected_operation, "{command}");
        assert_eq!(
            block_bash_policy::evaluate_bash_command(command, &root()),
            None,
            "generic remote observations must preserve the exact existing HookOutput for {command}"
        );
    }
}

#[test]
fn gh_api_operation_is_stable_across_flag_order() {
    for command in [
        "gh api -X POST user/following/example",
        "gh api user/following/example -X POST",
        "gh api --method=PATCH user/following/example",
        "gh api user/following/example --method=PATCH",
    ] {
        let observation = classify(command);

        assert_eq!(observation.operation, "gh.api", "{command}");
        assert_eq!(observation.effect, GovernanceEffect::Protected, "{command}");
    }
}

#[test]
fn semantic_observation_preserves_existing_block_bash_decisions() {
    let scratch = root()
        .parent()
        .unwrap_or_else(|| Path::new("/tmp"))
        .join("semantic-classifier-scratch");
    let scratch_read = format!("git -C {} status --short", scratch.display());
    assert_eq!(classify(&scratch_read).effect, GovernanceEffect::Observe);
    allow(&scratch_read);

    let merge = "gh pr merge 1949";
    assert_eq!(classify(merge).effect, GovernanceEffect::Protected);
    block(merge);

    let destructive = "git worktree remove ../old-work";
    assert_eq!(classify(destructive).effect, GovernanceEffect::Protected);
    block(destructive);

    let unknown_remote = "curl -X POST https://api.github.com/user/following/example";
    assert_eq!(classify(unknown_remote).effect, GovernanceEffect::Protected);
    block(unknown_remote);
}

#[test]
fn scratch_repository_checkout_and_switch_are_reversible_observations() {
    let scratch = root()
        .parent()
        .unwrap_or_else(|| Path::new("/tmp"))
        .join("semantic-classifier-scratch");

    for subcommand in ["checkout main", "switch main"] {
        let command = format!("git -C {} {subcommand}", scratch.display());
        let observation = classify(&command);

        assert_eq!(observation.target, RepositoryTarget::ExternalPath);
        assert_eq!(observation.confidence, ObservationConfidence::Heuristic);
        assert_eq!(observation.reason, "lexical_external_repository_unverified");
        assert_eq!(observation.effect, GovernanceEffect::Reversible);
        block(&command);
    }
}

#[test]
fn lexical_external_paths_never_claim_exact_repository_authority() {
    let external_root = root()
        .parent()
        .unwrap_or_else(|| Path::new("/tmp"))
        .join("unverified-external");

    for target in [
        external_root.join("sibling"),
        external_root.join("arbitrary/path"),
    ] {
        let command = format!("git -C {} status --short", target.display());
        let observation = classify(&command);

        assert_eq!(observation.target, RepositoryTarget::ExternalPath);
        assert_eq!(observation.confidence, ObservationConfidence::Heuristic);
        assert_eq!(observation.reason, "lexical_external_repository_unverified");
    }
}

#[cfg(unix)]
#[test]
fn symlinked_path_classification_is_lexical_and_never_exact() {
    use std::os::unix::fs::symlink;

    let fixture = tempfile::tempdir().expect("semantic path fixture");
    let managed = fixture.path().join("managed");
    let external = fixture.path().join("external");
    let linked = managed.join("linked-repository");
    std::fs::create_dir_all(&managed).expect("create managed fixture");
    std::fs::create_dir_all(&external).expect("create external fixture");

    let command = format!("git -C {} status --short", linked.display());
    let before = effect_classifier::classify_bash_command(&command, &managed, &managed)
        .expect("classify missing lexical path");
    symlink(&external, &linked).expect("create external repository symlink");
    let after = effect_classifier::classify_bash_command(&command, &managed, &managed)
        .expect("classify symlinked lexical path");

    assert_eq!(
        after, before,
        "classifier must not consult filesystem state"
    );
    assert_eq!(after.target, RepositoryTarget::ManagedCurrent);
    assert_eq!(after.confidence, ObservationConfidence::Heuristic);
    assert_eq!(after.reason, "lexical_managed_path_unverified");
}

#[test]
fn managed_current_checkout_and_switch_remain_protected_observations() {
    for command in ["git checkout main", "git switch main"] {
        let observation = classify(command);

        assert_eq!(observation.target, RepositoryTarget::ManagedCurrent);
        assert_eq!(observation.effect, GovernanceEffect::Protected);
        block(command);
    }
}

#[test]
fn managed_authority_and_destructive_commands_are_protected_observations_only() {
    let managed_root = root();
    let commands = [
        "git restore -- src/lib.rs".to_string(),
        format!("rm -f {}/src/lib.rs", managed_root.display()),
        format!("rmdir {}/target/tmp", managed_root.display()),
        format!("unlink {}/src/generated.rs", managed_root.display()),
        format!("truncate -s 0 {}/src/lib.rs", managed_root.display()),
        format!("shred {}/secrets.txt", managed_root.display()),
        format!("chmod 600 {}/config.json", managed_root.display()),
        format!("chown 1000:1000 {}/config.json", managed_root.display()),
        format!(
            "dd if=/dev/zero of={}/artifact.bin bs=1 count=1",
            managed_root.display()
        ),
    ];

    for command in commands {
        let observation = classify(&command);

        assert_eq!(
            observation.target,
            RepositoryTarget::ManagedCurrent,
            "{command}"
        );
        assert_eq!(observation.effect, GovernanceEffect::Protected, "{command}");
        assert_eq!(
            block_bash_policy::evaluate_bash_command(&command, &managed_root),
            None,
            "observe-only classification must preserve the exact existing HookOutput for {command}"
        );
    }
}

#[test]
fn managed_git_ref_history_and_path_restore_are_protected_observations_only() {
    let commands = [
        "git reset",
        "git reset HEAD~1",
        "git reset --soft HEAD~1",
        "git reset --mixed HEAD~1",
        "git reset --merge HEAD~1",
        "git reset --keep HEAD~1",
        "git update-ref refs/heads/main HEAD~1",
        "git rebase main",
        "git commit --amend --no-edit",
        "git tag -d v1.0.0",
        "git tag --delete v1.0.0",
        "git tag -f v1.0.0 HEAD~1",
        "git tag --force v1.0.0 HEAD~1",
        "git checkout -- src/lib.rs",
        "git checkout HEAD~1 -- src/lib.rs",
        "git checkout --ours src/lib.rs",
        "git checkout --theirs src/lib.rs",
        "git checkout --patch src/lib.rs",
    ];

    for command in commands {
        let observation = classify(command);
        let expected_decision = if command == "git checkout --patch src/lib.rs" {
            ExistingHookDecision::BranchSwitchBlock
        } else {
            ExistingHookDecision::Allow
        };

        assert_eq!(
            observation.target,
            RepositoryTarget::ManagedCurrent,
            "{command}"
        );
        assert_eq!(observation.effect, GovernanceEffect::Protected, "{command}");
        assert_eq!(
            block_bash_policy::evaluate_bash_command(command, &root()),
            expected_existing_hook_output(expected_decision, command),
            "observation must preserve the exact existing HookOutput for {command}"
        );
    }

    for command in [
        "git commit -m local-change",
        "git merge main",
        "git cherry-pick HEAD~1",
        "git revert HEAD",
        "git am patch.mbox",
        "git tag v1.0.0",
    ] {
        assert_eq!(
            classify(command).effect,
            GovernanceEffect::Reversible,
            "normal local history work must remain reversible: {command}"
        );
        assert_eq!(
            block_bash_policy::evaluate_bash_command(command, &root()),
            None,
            "normal local work must preserve its exact existing HookOutput for {command}"
        );
    }

    for command in [
        "git branch --show-current",
        "git branch --list",
        "git tag --list",
    ] {
        assert_eq!(
            classify(command).effect,
            GovernanceEffect::Observe,
            "{command}"
        );
        assert_eq!(
            block_bash_policy::evaluate_bash_command(command, &root()),
            None,
            "read-only Git queries must preserve their exact existing HookOutput for {command}"
        );
    }
}

#[test]
fn external_branch_navigation_stays_reversible_but_path_restore_is_protected() {
    let scratch = root()
        .parent()
        .unwrap_or_else(|| Path::new("/tmp"))
        .join("semantic-classifier-scratch");

    for subcommand in ["checkout main", "switch main"] {
        let command = format!("git -C {} {subcommand}", scratch.display());
        assert_eq!(
            classify(&command).effect,
            GovernanceEffect::Reversible,
            "{command}"
        );
        assert_eq!(
            block_bash_policy::evaluate_bash_command(&command, &root()),
            expected_existing_hook_output(ExistingHookDecision::BranchSwitchBlock, &command),
            "external branch navigation must preserve its exact existing HookOutput for {command}"
        );
    }

    for (subcommand, expected_decision) in [
        ("checkout -- src/lib.rs", ExistingHookDecision::Allow),
        ("checkout HEAD~1 -- src/lib.rs", ExistingHookDecision::Allow),
        ("checkout --ours src/lib.rs", ExistingHookDecision::Allow),
        ("checkout --theirs src/lib.rs", ExistingHookDecision::Allow),
        (
            "checkout --patch src/lib.rs",
            ExistingHookDecision::BranchSwitchBlock,
        ),
        ("checkout -f main", ExistingHookDecision::BranchSwitchBlock),
        (
            "switch --discard-changes main",
            ExistingHookDecision::BranchSwitchBlock,
        ),
        (
            "checkout -B rewritten",
            ExistingHookDecision::BranchSwitchBlock,
        ),
        (
            "switch -C rewritten",
            ExistingHookDecision::BranchSwitchBlock,
        ),
    ] {
        let command = format!("git -C {} {subcommand}", scratch.display());
        let observation = classify(&command);

        assert_eq!(
            observation.target,
            RepositoryTarget::ExternalPath,
            "{command}"
        );
        assert_eq!(observation.effect, GovernanceEffect::Protected, "{command}");
        assert_eq!(
            block_bash_policy::evaluate_bash_command(&command, &root()),
            expected_existing_hook_output(expected_decision, &command),
            "observation must preserve the exact existing HookOutput for {command}"
        );
    }
}

#[test]
fn blocks_branch_policy_commands() {
    block("git rebase -i origin/main");
    block("git checkout main");
}

#[test]
fn blocks_cd_outside_worktree() {
    block(&format!("cd {}", outside_root().display()));
}

#[test]
fn blocks_file_ops_outside_worktree() {
    block("rm -rf /");
    block(&format!(
        "cp {}/foo.txt {}/foo.txt",
        root().display(),
        std::env::temp_dir()
            .ancestors()
            .last()
            .unwrap()
            .join("gwt-test-outside")
            .display()
    ));
}

#[test]
fn blocks_git_dir_override_env_vars() {
    block("GIT_DIR=/other/.git git status");
    block("export GIT_WORK_TREE=/somewhere");
}

#[test]
fn allows_github_workflow_reads() {
    for (category, verbs) in [
        ("issue", &["view", "list", "status"][..]),
        (
            "pr",
            &[
                "view",
                "list",
                "checks",
                "diff",
                "status",
                "reviews",
                "review-threads",
            ][..],
        ),
        ("run", &["view", "list", "watch"][..]),
    ] {
        for verb in verbs {
            allow(&format!("gh {category} {verb}"));
        }
    }
    allow("env GH_TOKEN=test gh issue view 1942");
    allow("gh api repos/akiojin/gwt/issues/1942");
    allow("gh api /repos/akiojin/gwt/issues/1942/comments");
    allow("gh api -X GET repos/akiojin/gwt/pulls/1949");
    allow("gh api --method=GET repos/akiojin/gwt/actions/runs/123456789");
    allow("gh api repos/akiojin/gwt/actions/jobs/123456789");
    allow("gh api repos/akiojin/gwt/check-runs/123456789");
    allow("gh api repos/akiojin/gwt/check-suites/123456789");
    allow("gh api graphql -f query='query { repository(owner:\"akiojin\", name:\"gwt\") { issue(number:1942) { id } } }'");
    allow("gh api graphql -f query='query { repository(owner:\"akiojin\", name:\"gwt\") { pullRequest(number:1949) { id } } }'");
}

#[test]
fn blocks_github_workflow_mutations() {
    for (category, verbs) in [
        (
            "issue",
            &["create", "comment", "close", "reopen", "edit", "delete"][..],
        ),
        (
            "pr",
            &[
                "create", "edit", "ready", "draft", "comment", "merge", "close", "review", "reopen",
            ][..],
        ),
        ("run", &["rerun", "cancel", "delete"][..]),
    ] {
        for verb in verbs {
            block(&format!("gh {category} {verb}"));
        }
    }
    block("gh issue create --title \"fix: issue\" --body \"details\"");
    block("gh issue comment 1942 --body \"done\"");
    block("gh pr create --base main --head feature/x --title test --body body");
    block("gh pr ready 1949 --undo");
    block("gh pr merge --auto 1949");
    block("gh pr merge --disable-auto 1949");
    block("gh pr -R akiojin/gwt merge 1949");
    block("gh --repo=akiojin/gwt issue close 1942");
    block("env GH_TOKEN=test gh issue edit 1942 --title updated");
    for method in ["POST", "PATCH", "PUT", "DELETE"] {
        block(&format!("gh api -X {method} repos/akiojin/gwt/issues/1942"));
    }
    block("gh api repos/akiojin/gwt/issues/1942/comments -f body=updated");
    block("gh api graphql -f query='mutation { closeIssue(input: {issueId:\"id\"}) { clientMutationId } }'");
}

#[test]
fn blocks_github_writes_inside_execution_wrappers() {
    for command in [
        "timeout 60 gh pr merge 481 --auto --merge",
        "env -u GH_TOKEN CI=1 timeout --signal TERM 60 nice -n 10 command gh pr merge 481",
        "command -- gh issue close 481",
        "xargs -I {} gh pr merge {} --auto",
        "bash -lc 'gh pr merge 481 --auto'",
        "sh -c 'timeout 60 gh pr merge 481'",
        "pwsh -NoProfile -c \"gh pr merge 481 --auto\"",
        "(gh pr merge 481 --auto)",
        "printf 481 | xargs gh pr merge --auto",
        "for n in 478 481 479; do timeout 60 gh pr merge $n --auto --merge; done",
        "timeout 60 gh api -X PATCH repos/o/r/pulls/481 -f title=updated",
        "bash -c 'gh api graphql -f query=\"mutation { closeIssue(input: {}) { clientMutationId } }\"'",
        "nice -n 10 curl -X DELETE https://api.github.com/repos/o/r/issues/481",
        r#"gh issue comment 481 --body "say \"hi""#,
        "timeout 60 gh pr comment 481 --body can\\'t",
        "for n in 481; do (gh pr merge $n); done",
        "if (gh pr merge 481); then echo done; fi",
        "bash -ec 'gh pr merge 481'",
        "xargs --replace gh pr merge {}",
        "env -S 'gh pr merge 481'",
        r#"pwsh -c 'gh issue comment 481 --body "say `"hi"'"#,
    ] {
        block(command);
    }
}

#[test]
fn execution_wrapper_reads_and_quoted_command_data_stay_allowed() {
    for command in [
        "timeout 60 gh pr view 481",
        "env -u GH_TOKEN nice -n 10 command gh issue list",
        "xargs -I {} gh pr view {}",
        "bash -lc 'gh pr view 481'",
        "pwsh -NoProfile -c \"gh pr checks 481\"",
        "echo 'timeout 60 gh pr merge 481'",
        "printf '%s' 'bash -c gh pr merge 481'",
        "bash -c 'echo \"gh pr merge 481\"'",
        "timeout 60 gh issue list --search 'x; gh pr merge 481'",
        "nice echo 'gh pr merge 481'",
        "command -v gh pr merge",
        "command -p -v gh pr merge",
        "command -pv gh pr merge",
        "bash script.sh -c 'gh pr merge 481'",
        "env -S \"echo 'gh pr merge 481'\"",
        r#"C:\tools\gh.exe pr view 481"#,
        r#"echo gh\ pr\ merge"#,
        r#"pwsh -c 'Write-Output "say `"hi; gh pr merge 481"'"#,
        r#"pwsh -c 'gh pr view 481 --jq "say `"hi; gh pr merge 481"'"#,
    ] {
        allow(command);
    }
}

#[test]
fn github_workflow_policy_normalizes_executable_names() {
    for executable in ["/usr/bin/gh", "gh.exe", "./bin/gh", "./bin/gh.exe"] {
        allow(&format!("{executable} pr view 1949"));
        block(&format!("{executable} pr edit 1949 --title updated"));
    }
}

#[test]
fn blocks_long_sleep_pr_ci_polling_commands() {
    block("sleep 280 && gwtd pr view 1949");
    block("gwtd pr checks 1949; sleep 280");
    block("while true; do gwtd pr checks 1949; sleep 2m; done");
    block("sleep 280 && /Applications/GWT.app/Contents/MacOS/gwtd pr checks 1949");
    block("sleep 280 && gh run view 123456789");
    block("gh run view 123456789; sleep 0.5h");
}

#[test]
fn allows_bounded_or_non_pr_sleep_commands() {
    allow("sleep 30 && gwtd pr checks 1949");
    allow("sleep 280 && echo done");
}

#[test]
fn github_workflow_block_message_points_to_canonical_gwt_surfaces() {
    // `permissionDecisionReason` is the single field PreToolUse actually
    // surfaces, so the canonical alternatives and the blocked command
    // must all land inside it — otherwise the LLM/user only sees the
    // short rule name and has no recovery path.
    let decision =
        block_bash_policy::evaluate_bash_command("gh pr edit 1949 --title updated", &root())
            .expect("workflow gh mutation must block");
    let visible = decision.permission_decision_reason();

    for required in [
        "GitHub workflow mutations",
        "GitHub reads may use direct `gh` commands",
        "JSON-envelope operations",
        "issue.edit",
        "pr.edit",
        "pr.ready",
        "actions.rerun",
        "Blocked command: gh pr edit 1949 --title updated",
    ] {
        assert!(
            visible.contains(required),
            "{required:?} missing from permission_decision_reason: {visible}"
        );
    }
    assert!(!visible.contains("pr.draft"), "{visible}");
}

#[test]
fn github_workflow_cli_blocks_gh_pr_merge_and_names_the_automation_path() {
    let decision = block_bash_policy::evaluate_bash_command("gh pr merge 1949", &root())
        .expect("gh pr merge must block");
    let visible = decision.permission_decision_reason();
    // Issue #4396: the message used to name `pr.merge`, which no operation
    // implements. Delivery uses merge automation with existing CI/review gates.
    assert!(
        visible.contains("gwtd has no direct merge operation")
            && visible.contains("existing merge automation and CI/review gates decide delivery"),
        "block message must name the real merge path: {visible}"
    );
    assert!(!visible.contains("`pr.merge`"), "{visible}");
    for alternative in [
        "pr.auto_merge.enable",
        "reviewed_head_sha",
        "external forks",
        "human must merge",
    ] {
        assert!(visible.contains(alternative), "{visible}");
    }
    assert!(
        visible.contains("Blocked command: gh pr merge 1949"),
        "{visible}"
    );
}

#[test]
fn github_draft_paths_are_refused_without_a_draft_alternative() {
    for command in [
        "gh pr create --draft --title test --body body",
        "gh pr create -d --title test --body body",
        "gh pr ready 1949 --undo",
    ] {
        let decision = block_bash_policy::evaluate_bash_command(command, &root())
            .expect("Draft path must block");
        let visible = decision.permission_decision_reason();
        assert!(visible.contains("Draft PRs are prohibited"), "{visible}");
        assert!(visible.contains("pr.ready"), "{visible}");
        assert!(!visible.contains("pr.draft"), "{visible}");
        assert_eq!(classify(command).effect, GovernanceEffect::Protected);
    }
}

/// The shell accepts a redirection anywhere, so the words after it count.
#[test]
fn a_redirection_does_not_end_the_command() {
    for command in [
        "gh pr 2>/dev/null merge 5",
        "gh pr &>/dev/null merge 5",
        "gh >log pr merge 5",
    ] {
        assert!(
            block_bash_policy::evaluate_bash_command(command, &root()).is_some(),
            "{command}"
        );
    }
    allow("ls 2>/dev/null src");
}

#[test]
fn long_sleep_pr_ci_block_message_points_to_board_handoff() {
    let command = "sleep 280 && gwtd pr checks 1949";
    let decision = block_bash_policy::evaluate_bash_command(command, &root())
        .expect("long PR polling sleep must block");
    let visible = decision.permission_decision_reason();

    for required in [
        "Long PR/CI polling sleeps are not allowed",
        "JSON operation `pr.checks`",
        "JSON operation `board.post`",
        "instead of sleeping",
        command,
    ] {
        assert!(
            visible.contains(required),
            "{required:?} missing from permission_decision_reason: {visible}"
        );
    }
}

#[test]
fn allows_read_only_and_in_worktree_commands() {
    allow("git branch --list");
    allow("git checkout HEAD -- foo.rs");
    allow(&format!("mkdir {}/new-dir", root().display()));
}

#[test]
fn allows_non_workflow_github_cli_commands() {
    allow("gh auth status");
    allow("gh repo view");
    allow("gh release list");
    allow("gh api user");
    allow("gh api graphql -f query='query { viewer { login } }'");
}

#[test]
fn allows_search_patterns_that_mention_blocked_github_commands() {
    allow(r#"rg -n "gh pr checks|gh run view|gh api graphql" .codex"#);
}
