//! Autonomous completion validates the owner PR when product delivery is needed.

use super::{delivered_owner, execution_state as execution, verification_record as verification};
use crate::cli::{CliEnv, PrCommand};
use gwt_git::pr_status::PrState;

/// Repository-filtered discovery data; readiness is read fresh after selection.
#[derive(Debug, Clone)]
pub struct CompletionPrCandidate {
    pub number: u64,
    pub url: String,
    pub head_ref_name: String,
    pub head_sha: String,
    /// Configured base; empty when the read did not report one.
    pub base_ref_name: String,
}

/// Admit the autonomous owner's completion before any terminal state is
/// written, and pin the verification snapshot through the subsequent commit.
/// Manual and unrelated lifecycle operations retain their existing contracts.
/// `expected_owner` is the owner `build.complete` names; `execution.complete`
/// settles the Session's own execution and names none.
pub(super) fn admit<E: CliEnv>(
    env: &mut E,
    session_id: &str,
    expected_owner: Option<u64>,
    explicit_pr: Option<u64>,
    out: &mut String,
) -> Result<Option<String>, String> {
    if execution::session_launch_route(Some(session_id)) != Some(gwt_agent::LaunchRoute::Autonomous)
    {
        return Ok(None);
    }
    let worktree = gwt_core::paths::resolve_current_worktree_root(env.repo_path());
    let owner = execution::load(&worktree).map_err(|error| error.to_string())?
        .ok_or("autonomous PR completion has no owning Execution record. Run execution.status and restore the owning execution before retrying completion")?;
    if owner.primary_session_id != session_id
        || expected_owner.is_some_and(|number| owner.owner_number != number)
    {
        return Err("autonomous PR completion owner/Session does not match. Run execution.status and restore the owning execution before retrying completion".into());
    }
    if owner.status != execution::ExecutionControlStatus::Active {
        return Ok(None);
    }
    let verification_error = |evidence: verification::EvidenceStatus| {
        format!(
            "PR completion requires current verification: {}. Run verify.plan / verify.run and retry completion.",
            evidence.describe()
        )
    };
    let verified = verification::load(&worktree)
        .map_err(|error| verification_error(verification::evidence_read_error(&error)))?
        .ok_or_else(|| verification_error(verification::EvidenceStatus::MissingRecord))?;
    let plan = verification::load_plan(&worktree)
        .map_err(|error| verification_error(verification::evidence_read_error(&error)))?;
    let evidence = verification::evaluate_evidence_snapshot(
        &worktree,
        session_id,
        Some(owner.owner_number),
        plan.as_ref(),
        &verified,
    );
    if !matches!(
        evidence,
        verification::EvidenceStatus::Fresh | verification::EvidenceStatus::FreshWithQuarantine
    ) {
        return Err(verification_error(evidence));
    }
    let verified_head = verified
        .verified_head
        .as_deref()
        .ok_or("PR completion verified HEAD is unknown; rerun verify.run")?;
    let branch = gwt_git::Repository::open(&worktree)
        .and_then(|repo| repo.current_branch())
        .map_err(|error| error.to_string())?
        .ok_or("PR completion requires the owning branch")?;
    // A derived plan can exclude generated outputs, so check the current
    // unfiltered product surface before exempting a ledger-only run.
    if explicit_pr.is_none()
        && evidence == verification::EvidenceStatus::Fresh
        && verified
            .verification_plan_snapshot
            .as_ref()
            .is_some_and(|plan| {
                plan.derived
                    && plan.commands.is_empty()
                    && plan.surfaces == ["trivial(ledger_only)"]
            })
    {
        if let delivered_owner::SourceSurface::Zero { base } =
            delivered_owner::probe_source_surface(&worktree)
        {
            out.push_str(&format!(
                "completion: ledger-only verification and zero product source against {base}; no delivery PR required\n"
            ));
            return Ok(Some(verified.content_hash.clone()));
        }
    }
    // execution-gate-removal FR-035: point at the operation that was called,
    // since the other one may have no lifecycle to settle.
    let selector = match expected_owner {
        Some(owner) => {
            format!("build.complete with params.spec:{owner} and params.pr:<number>")
        }
        None => "execution.complete with params.pr:<number>".to_string(),
    };
    let candidates = env
        .fetch_completion_pr_candidates(explicit_pr)
        .map_err(|error| match explicit_pr {
            Some(number) => format!("PR #{number} read failed: {error}. Check the number, restore the read, and retry completion."),
            None => format!("owner PR read failed: {error}. Restore the read, or name the delivered PR through {selector}, and retry completion."),
        })?;
    let candidates: Vec<_> = candidates
        .iter()
        .filter(|pr| {
            pr.head_ref_name == branch && explicit_pr.is_none_or(|number| pr.number == number)
        })
        .collect();
    let pr = if let Some(number) = explicit_pr {
        candidates.first().copied().ok_or_else(|| format!("explicit PR #{number} does not belong to the execution branch/repository. Check the target and retry completion."))?
    } else {
        if candidates.is_empty() {
            return Err(format!("owner branch {branch} has no PR. Create its Ready PR through pr.create, finish CI and review repair, then retry completion."));
        }
        let mut matching: Vec<_> = candidates
            .iter()
            .copied()
            .filter(|pr| pr.head_sha == verified_head)
            .collect();
        if matching.is_empty() {
            matching = candidates
                .iter()
                .copied()
                .filter(|pr| {
                    verification::preserves_verified_head(&worktree, verified_head, &pr.head_sha)
                })
                .collect();
        }
        if matching.is_empty() {
            matching = candidates
                .iter()
                .copied()
                .filter(|pr| {
                    verification::preserves_verified_head(&worktree, &pr.head_sha, verified_head)
                })
                .collect();
        }
        // Delivered receipt inheritance (#6893); `validate` still requires
        // the selected PR to be merged.
        if matching.is_empty() {
            matching = candidates
                .iter()
                .copied()
                .filter(|pr| {
                    verification::inherits_delivered_receipt(
                        &worktree,
                        &pr.head_sha,
                        verified_head,
                        &pr.base_ref_name,
                    )
                })
                .collect();
            // A reused owner branch keeps every earlier merged slice. Settle
            // on the newest delivery: the head no other inheriting head
            // descends from (#7321). Equal or sibling heads stay ambiguous.
            if matching.len() > 1 {
                let newest: Vec<_> = matching
                    .iter()
                    .copied()
                    .filter(|pr| {
                        !matching.iter().any(|other| {
                            other.head_sha != pr.head_sha
                                && verification::git_is_ancestor(
                                    &worktree,
                                    &pr.head_sha,
                                    &other.head_sha,
                                ) == Ok(true)
                        })
                    })
                    .collect();
                if newest.len() == 1 {
                    matching = newest;
                }
            }
        }
        if matching.len() != 1 {
            let numbers = candidates
                .iter()
                .map(|pr| format!("PR #{}", pr.number))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!("cannot uniquely select a completion PR for verified HEAD {verified_head}. Candidates: {numbers}. Repair an unmatched head or specify {selector}, then retry completion."));
        }
        matching[0]
    };
    let snapshot = env.fetch_completion_pr(pr.number).map_err(|error| {
        format!(
            "PR #{} completion read failed: {error}. Restore the read and retry completion.",
            pr.number
        )
    })?;
    let fields = &snapshot.inventory;
    let refuse = |reason: &str| {
        format!("PR #{} completion refused: {reason}. The owning implementation agent must repair the PR, rerun verification when needed, and retry completion.", pr.number)
    };
    let wait_for_merge =
        "PR is still open; wait for CI, auto-merge and confirmed merge before completion";
    if snapshot.head_sha != pr.head_sha {
        return Err(refuse("PR head changed after candidate selection"));
    }
    let validate = |snapshot: &gwt_git::pr_status::PrCompletionSnapshot| -> Result<(), String> {
        let fields = &snapshot.inventory;
        if fields.number != pr.number || fields.url != pr.url || fields.head_ref_name != branch {
            return Err(refuse("PR does not belong to the execution branch"));
        }
        // A fresh run may include the merged PR's later Work receipt, or a
        // startup HEAD fast-forwarded onto the base that already delivered
        // other owners' product (#6893). Undelivered product still refuses.
        let preserves_head =
            verification::preserves_verified_head(&worktree, verified_head, &snapshot.head_sha)
                || (snapshot.state == PrState::Merged
                    && (verification::preserves_verified_head(
                        &worktree,
                        &snapshot.head_sha,
                        verified_head,
                    ) || verification::inherits_delivered_receipt(
                        &worktree,
                        &snapshot.head_sha,
                        verified_head,
                        &fields.base_ref_name,
                    )));
        if !preserves_head {
            return Err(refuse("PR head differs from the verified HEAD"));
        }
        if snapshot.state == PrState::Closed {
            return Err(refuse("PR is closed without merging"));
        }
        if snapshot.state == PrState::Open {
            let ci_headed = !fields.is_draft && super::pr::uses_ci_headed_evidence(&fields.body);
            if let Some(blocker) = fields
                .completion_blocker()
                .filter(|blocker| !ci_headed || *blocker != "agent_visual_check_unknown")
            {
                return Err(refuse(blocker));
            }
            if ci_headed {
                return Err(refuse(wait_for_merge));
            }
            let ready_record =
                super::pr::ready_verification(&worktree, Some(session_id), &fields.body, true)
                    .map_err(|reason| refuse(&reason))?
                    .ok_or_else(|| refuse("autonomous Ready evidence is missing"))?;
            if ready_record.content_hash != verified.content_hash {
                return Err(refuse("verification evidence changed during PR validation"));
            }
        }
        Ok(())
    };
    validate(&snapshot)?;
    // Re-read the remote head after the readiness probes. Unknown is a
    // refusal, including a PR whose branch moved after the first snapshot.
    if env
        .fetch_pr_head_sha(pr.number)
        .map_err(|error| refuse(&error.to_string()))?
        .as_deref()
        != Some(snapshot.head_sha.as_str())
    {
        return Err(refuse(
            "PR head changed or became unreadable during validation",
        ));
    }
    if snapshot.state == PrState::Open && fields.is_draft {
        let code = super::pr::run(env, PrCommand::Ready { number: pr.number }, out)
            .map_err(|error| refuse(&error.to_string()))?;
        if code != 0 {
            return Err(refuse("canonical pr.ready gate refused the handoff"));
        }
        let ready = env
            .fetch_completion_pr(pr.number)
            .map_err(|error| refuse(&format!("post-Ready PR read failed: {error}")))?;
        validate(&ready)?;
        if ready.head_sha != snapshot.head_sha {
            return Err(refuse("PR head changed during pr.ready"));
        }
        if ready.state == PrState::Open && ready.inventory.is_draft {
            return Err(refuse("PR is still Draft after pr.ready"));
        }
        if env
            .fetch_pr_head_sha(pr.number)
            .map_err(|error| refuse(&error.to_string()))?
            .as_deref()
            != Some(snapshot.head_sha.as_str())
        {
            return Err(refuse(
                "PR head changed or became unreadable during pr.ready",
            ));
        }
    }
    if snapshot.state == PrState::Open {
        return Err(refuse(wait_for_merge));
    }
    Ok(Some(verified.content_hash.clone()))
}

#[cfg(test)]
mod tests {
    use super::super::{execution_state as execution, verification_record as verification};
    use crate::cli::{CliEnv, SkillStateAction, TestEnv};

    use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};
    use gwt_git::pr_status::PrState;
    use std::path::Path;

    fn prepare(repo: &Path, session_id: &str) {
        crate::cli::trusted_store::init_git_repo_with_origin(repo);
        let branch = "work/completion-fixture";
        let output = gwt_core::process::hidden_command("git")
            .args(["branch", "-m", branch])
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(gwt_core::process::resolved_command(
            gwt_core::process::ProcessPlanRequest::new("git")
                .args(["update-ref", "refs/remotes/origin/develop", "HEAD"])
                .current_dir(repo)
        )
        .unwrap()
        .status()
        .unwrap()
        .success());
        let mut session = gwt_agent::Session::new(repo, branch, gwt_agent::AgentId::Codex);
        session.id = session_id.into();
        session.launch_route = gwt_agent::LaunchRoute::Autonomous;
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        execution::save(
            repo,
            &execution::ExecutionControlRecord {
                owner_kind: execution::ExecutionOwnerKind::Issue,
                owner_number: 5034,
                primary_session_id: session_id.into(),
                entrypoint: "gwt-execute".into(),
                bundled_required_owners: Vec::new(),
                status: execution::ExecutionControlStatus::Active,
                blocked_reason: None,
                missing_verification: None,
                launched_at: gwt_core::timestamp::UtcTimestamp::now(),
                settled_at: None,
                completion_evidence: None,
                transfers: Vec::new(),
                recoveries: Vec::new(),
                content_hash: String::new(),
                permission_decision: None,
            },
        )
        .unwrap();
        verification::save_plan(
            repo,
            &verification::VerificationPlanRecord::from(verification::VerificationPlanData {
                format_version: Some(1),
                session_id: session_id.into(),
                owner_number: Some(5034),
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
        verification::run_verification(repo, session_id, &["git --version".into()]).unwrap();
    }

    fn seed_pr(env: &mut TestEnv, draft: bool, state: gwt_git::pr_status::PrState) {
        let branch = gwt_git::Repository::open(env.repo_path())
            .unwrap()
            .current_branch()
            .unwrap()
            .unwrap();
        let value = serde_json::json!({
            "number": 9001, "title": "fix: owner completion", "url": "https://github.com/o/r/pull/9001",
            "state": state.to_string(), "isDraft": draft, "headRefName": branch,
            "baseRefName": "develop", "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN",
            "reviewDecision": "APPROVED", "statusCheckRollup": [{"status":"COMPLETED","conclusion":"SUCCESS"}],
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
        env.pr_quarantine_contexts.insert(
            9001,
            super::super::pr::PrQuarantineContext {
                number: 9001,
                body: inventory.body.clone(),
                comments: Vec::new(),
            },
        );
        env.seed_current_pr(Some(pr.clone()));
        env.seed_pr(9001, pr);
        env.completion_prs.insert(
            9001,
            gwt_git::pr_status::PrCompletionSnapshot {
                state,
                head_sha: verification::load(env.repo_path())
                    .unwrap()
                    .unwrap()
                    .verified_head
                    .clone()
                    .unwrap(),
                inventory,
            },
        );
    }

    fn commit_fixture_change(repo: &Path, path: &str) {
        for args in [
            vec!["add", "--", path],
            vec!["commit", "-qm", "chore(work): record completion receipt"],
        ] {
            let output = gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(repo)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        }
    }

    fn commit_and_reverify(repo: &Path, session_id: &str, path: &str) {
        commit_fixture_change(repo, path);
        let mut plan = verification::load_plan(repo).unwrap().unwrap();
        plan.worktree_fingerprint.clear();
        verification::save_plan(repo, &plan).unwrap();
        verification::run_verification(repo, session_id, &["git --version".into()]).unwrap();
        assert_eq!(
            verification::evaluate_evidence(repo, session_id, Some(5034)),
            verification::EvidenceStatus::Fresh
        );
    }

    #[test]
    fn autonomous_completion_accepts_reverified_receipt_only_for_merged_pr() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let session_id = "completion-pr-reverified-receipt";
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, session_id);
        let repo = tempfile::tempdir().unwrap();
        prepare(repo.path(), session_id);
        let mut env = TestEnv::new(repo.path().into());
        seed_pr(&mut env, false, PrState::Open);
        let event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Pr,
            "work-completion-receipt",
            gwt_core::timestamp::UtcTimestamp::now(),
        );
        gwt_core::workspace_projection::record_workspace_work_event(repo.path(), event).unwrap();
        commit_and_reverify(repo.path(), session_id, ".gwt/work/events");
        let mut out = String::new();
        assert!(
            super::admit(&mut env, session_id, Some(5034), Some(9001), &mut out)
                .unwrap_err()
                .contains("PR head differs")
        );

        env.completion_prs.get_mut(&9001).unwrap().state = PrState::Merged;
        for explicit_pr in [Some(9001), None] {
            assert!(
                super::admit(&mut env, session_id, Some(5034), explicit_pr, &mut out)
                    .unwrap_or_else(|error| panic!("{explicit_pr:?}: {error}"))
                    .is_some()
            );
        }

        // A forward-preserving candidate must retain priority over this old PR.
        let event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Pr,
            "work-completion-receipt",
            gwt_core::timestamp::UtcTimestamp::now(),
        );
        gwt_core::workspace_projection::record_workspace_work_event(repo.path(), event).unwrap();
        commit_fixture_change(repo.path(), ".gwt/work/events");
        let head = gwt_core::process::hidden_command("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(head.status.success());
        let mut newer = env.completion_prs[&9001].clone();
        newer.head_sha = String::from_utf8(head.stdout).unwrap().trim().to_string();
        newer.inventory.number = 9002;
        newer.inventory.url = "https://github.com/o/r/pull/9002".into();
        env.completion_prs.insert(9002, newer);
        assert!(
            super::admit(&mut env, session_id, Some(5034), None, &mut out)
                .unwrap_or_else(|error| panic!("{error}"))
                .is_some()
        );
        assert_eq!(env.completion_pr_call_log.last(), Some(&9002));
    }

    /// Simulate the configured base landing the current HEAD (another
    /// owner's delivered PR) so the fixture mirrors a fresh launch whose
    /// startup HEAD was fast-forwarded onto develop.
    fn land_head_on_origin_develop(repo: &Path) {
        let output = gwt_core::process::hidden_command("git")
            .args(["update-ref", "refs/remotes/origin/develop", "HEAD"])
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    /// #6893: a merged owner PR settles from a fresh HEAD that also contains
    /// other owners' product commits, as long as develop already holds them.
    #[test]
    fn autonomous_completion_inherits_merged_receipt_across_delivered_product() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let session_id = "completion-pr-inherited-receipt";
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, session_id);
        let repo = tempfile::tempdir().unwrap();
        prepare(repo.path(), session_id);
        let mut env = TestEnv::new(repo.path().into());
        seed_pr(&mut env, false, PrState::Merged);
        std::fs::write(
            repo.path().join("other_owner.rs"),
            "product delivered by another owner's PR\n",
        )
        .unwrap();
        commit_fixture_change(repo.path(), "other_owner.rs");
        land_head_on_origin_develop(repo.path());
        let event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Pr,
            "work-completion-receipt",
            gwt_core::timestamp::UtcTimestamp::now(),
        );
        gwt_core::workspace_projection::record_workspace_work_event(repo.path(), event).unwrap();
        commit_and_reverify(repo.path(), session_id, ".gwt/work/events");
        let mut out = String::new();
        for explicit_pr in [Some(9001), None] {
            assert!(
                super::admit(&mut env, session_id, Some(5034), explicit_pr, &mut out)
                    .unwrap_or_else(|error| panic!("{explicit_pr:?}: {error}"))
                    .is_some()
            );
        }
        assert_eq!(
            execution::load(repo.path()).unwrap().unwrap().status,
            execution::ExecutionControlStatus::Active
        );
    }

    /// #7321 (#6117): a relaunch fast-forwards a reused owner branch whose
    /// earlier slices were all merged. Every merged PR then inherits the
    /// delivered receipt, and automatic selection must settle on the newest
    /// delivery instead of refusing the candidates as ambiguous.
    #[test]
    fn autonomous_completion_selects_newest_inherited_merged_pr_after_relaunch() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let session_id = "completion-pr-relaunch-history";
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, session_id);
        let repo = tempfile::tempdir().unwrap();
        prepare(repo.path(), session_id);
        let mut env = TestEnv::new(repo.path().into());
        // PR #9001 delivered the first slice at the prepared HEAD.
        seed_pr(&mut env, false, PrState::Merged);
        // PR #9002 delivered a later slice from the same owner branch.
        std::fs::write(repo.path().join("owner_slice.rs"), "second owner slice\n").unwrap();
        commit_fixture_change(repo.path(), "owner_slice.rs");
        let head = |repo: &Path| {
            let output = gwt_core::process::hidden_command("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(repo)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        };
        let mut newer = env.completion_prs[&9001].clone();
        newer.head_sha = head(repo.path());
        newer.inventory.number = 9002;
        newer.inventory.url = "https://github.com/o/r/pull/9002".into();
        env.completion_prs.insert(9002, newer);
        land_head_on_origin_develop(repo.path());
        // Relaunch fast-forwards onto develop holding another owner's product.
        std::fs::write(repo.path().join("other_owner.rs"), "other owner product\n").unwrap();
        commit_fixture_change(repo.path(), "other_owner.rs");
        land_head_on_origin_develop(repo.path());
        let event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Pr,
            "work-completion-relaunch",
            gwt_core::timestamp::UtcTimestamp::now(),
        );
        gwt_core::workspace_projection::record_workspace_work_event(repo.path(), event).unwrap();
        commit_and_reverify(repo.path(), session_id, ".gwt/work/events");

        let mut out = String::new();
        assert!(
            super::admit(&mut env, session_id, Some(5034), None, &mut out)
                .unwrap_or_else(|error| panic!("{error}"))
                .is_some()
        );
        assert_eq!(env.completion_pr_call_log.last(), Some(&9002));
        // The explicit build.complete selector also accepts the merged head.
        assert!(
            super::admit(&mut env, session_id, Some(5034), Some(9002), &mut out)
                .unwrap_or_else(|error| panic!("{error}"))
                .is_some()
        );
    }

    /// Receipt inheritance stays limited to a merged PR whose head reaches the
    /// verified HEAD: undelivered product on the branch, an unmerged PR (with
    /// or without red CI) and a foreign PR head are still refused.
    #[test]
    fn autonomous_completion_rejects_undelivered_product_unmerged_pr_and_foreign_head() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let session_id = "completion-pr-reverified-product";
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, session_id);
        let repo = tempfile::tempdir().unwrap();
        prepare(repo.path(), session_id);
        let mut env = TestEnv::new(repo.path().into());
        seed_pr(&mut env, false, PrState::Merged);
        std::fs::write(
            repo.path().join("product.rs"),
            "additional product change\n",
        )
        .unwrap();
        commit_and_reverify(repo.path(), session_id, "product.rs");
        let mut out = String::new();
        let admit = |env: &mut TestEnv, out: &mut String| {
            super::admit(env, session_id, Some(5034), Some(9001), out).unwrap_err()
        };
        // Undelivered product on the work branch: develop does not hold it.
        let error = admit(&mut env, &mut out);
        assert!(error.contains("PR head differs"), "undelivered: {error}");

        // Delivered product, but the owner PR is not merged.
        land_head_on_origin_develop(repo.path());
        env.completion_prs.get_mut(&9001).unwrap().state = PrState::Open;
        let error = admit(&mut env, &mut out);
        assert!(error.contains("PR head differs"), "unmerged: {error}");
        env.completion_prs
            .get_mut(&9001)
            .unwrap()
            .inventory
            .ci_status = "FAILURE".into();
        let error = admit(&mut env, &mut out);
        assert!(
            error.contains("PR head differs"),
            "unmerged red CI: {error}"
        );

        // Merged, but the PR head is not an ancestor of the verified HEAD.
        let pr = env.completion_prs.get_mut(&9001).unwrap();
        pr.state = PrState::Merged;
        pr.inventory.ci_status = "SUCCESS".into();
        pr.head_sha = "foreign-pr-head".into();
        let error = admit(&mut env, &mut out);
        assert!(error.contains("PR head differs"), "foreign head: {error}");
        assert_eq!(
            execution::load(repo.path()).unwrap().unwrap().status,
            execution::ExecutionControlStatus::Active
        );
    }

    #[test]
    fn autonomous_completion_selects_verified_merged_pr_before_later_open_slice() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _session =
            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "completion-pr-slices");
        let repo = tempfile::tempdir().unwrap();
        prepare(repo.path(), "completion-pr-slices");
        let mut env = TestEnv::new(repo.path().into());
        seed_pr(&mut env, false, gwt_git::pr_status::PrState::Merged);
        let mut later = env.completion_prs[&9001].clone();
        later.inventory.number = 9002;
        later.inventory.url = "https://github.com/o/r/pull/9002".into();
        later.head_sha = "later-unverified-slice".into();
        later.state = gwt_git::pr_status::PrState::Open;
        let mut pr = env.fetch_current_pr().unwrap().unwrap();
        pr.number = 9002;
        pr.url = later.inventory.url.clone();
        pr.state = later.state;
        env.seed_current_pr(Some(pr.clone()));
        env.seed_pr(9002, pr);
        env.completion_prs.insert(9002, later);
        let mut out = String::new();
        assert_eq!(
            execution::run(
                &mut env,
                execution::ExecutionCommand::Complete { pr: None },
                &mut out
            )
            .unwrap(),
            0,
            "{out}"
        );
        assert_eq!(env.completion_pr_call_log, vec![9001]);
        assert!(env.pr_ready_call_log.is_empty());

        // A successful completion pins its evidence. Replaying that result
        // must not need the transient verification record or remote PR again.
        let completed = execution::record_contents(repo.path()).unwrap();
        let pr_reads = env.completion_pr_call_log.clone();
        let candidate_reads = env.completion_pr_candidates_call_count;
        assert!(candidate_reads > 0);
        std::fs::remove_file(verification::state_path(repo.path())).unwrap();
        let trusted = super::super::trusted_store::trusted_dir_for_worktree(repo.path()).unwrap();
        std::fs::remove_file(trusted.join("verification-run.json")).unwrap();
        assert!(verification::load(repo.path()).unwrap().is_none());
        env.completion_prs.clear();
        let mut out = String::new();
        assert_eq!(
            execution::run(
                &mut env,
                execution::ExecutionCommand::Complete { pr: None },
                &mut out
            )
            .unwrap(),
            0,
            "completed replay: {out}"
        );
        assert!(out.contains("already settled"), "{out}");
        assert_eq!(execution::record_contents(repo.path()).unwrap(), completed);
        assert_eq!(env.completion_pr_call_log, pr_reads);
        assert_eq!(env.completion_pr_candidates_call_count, candidate_reads);
        assert!(env.pr_ready_call_log.is_empty());

        // Terminal replay keeps the owner, Session and integrity boundary.
        assert!(
            super::admit(&mut env, "completion-pr-slices", Some(5035), None, &mut out)
                .unwrap_err()
                .contains("owner/Session does not match")
        );
        let mut foreign = execution::load(repo.path()).unwrap().unwrap();
        foreign.primary_session_id = "another-session".into();
        execution::save(repo.path(), &foreign).unwrap();
        let foreign_bytes = execution::record_contents(repo.path()).unwrap();
        out.clear();
        assert_eq!(
            execution::run(
                &mut env,
                execution::ExecutionCommand::Complete { pr: None },
                &mut out
            )
            .unwrap(),
            2,
            "foreign replay: {out}"
        );
        assert_eq!(
            execution::record_contents(repo.path()).unwrap(),
            foreign_bytes
        );

        let tampered = completed.unwrap().replace("gwt-execute", "gwt-forged");
        super::super::trusted_store::write(
            repo.path(),
            "execution-control.json",
            tampered.as_bytes(),
        )
        .unwrap();
        out.clear();
        assert_eq!(
            execution::run(
                &mut env,
                execution::ExecutionCommand::Complete { pr: None },
                &mut out
            )
            .unwrap(),
            2,
            "tampered replay: {out}"
        );
        assert!(out.contains("integrity validation"), "{out}");
        assert_eq!(
            execution::record_contents(repo.path()).unwrap(),
            Some(tampered)
        );
        assert_eq!(env.completion_pr_call_log, pr_reads);
        assert_eq!(env.completion_pr_candidates_call_count, candidate_reads);
    }

    #[test]
    fn autonomous_design_only_completion_ignores_unmatched_prior_pr() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _spawn_host = crate::cli::test_support::declare_inherited_spawn_host();
        let session_id = "completion-pr-design-only";
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, session_id);
        let repo = tempfile::tempdir().unwrap();
        prepare(repo.path(), session_id);
        let mut env = TestEnv::new(repo.path().into());
        seed_pr(&mut env, false, PrState::Merged);
        env.completion_prs.get_mut(&9001).unwrap().head_sha = "unmatched-pr-head".into();
        let event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Pr,
            "work-completion-design-only",
            gwt_core::timestamp::UtcTimestamp::now(),
        );
        gwt_core::workspace_projection::record_workspace_work_event(repo.path(), event).unwrap();
        commit_fixture_change(repo.path(), ".gwt/work/events");

        use crate::cli::{run_collect, CliCommand};
        for command in [
            verification::VerifyCommand::Plan {
                commands: Vec::new(),
                derive: true,
            },
            verification::VerifyCommand::Run {
                commands: Vec::new(),
                max_wait_secs: None,
                headed_e2e_commands: Vec::new(),
                user_verification_result: None,
            },
        ] {
            let (code, out) = run_collect(&mut env, CliCommand::Verify(command)).unwrap();
            assert_eq!(code, 0, "{out}");
        }
        let verified = verification::load(repo.path()).unwrap().unwrap();
        assert_eq!(
            verified
                .verification_plan_snapshot
                .as_ref()
                .unwrap()
                .surfaces,
            ["trivial(ledger_only)"]
        );

        let mut out = String::new();
        assert_eq!(
            execution::run(
                &mut env,
                execution::ExecutionCommand::Complete { pr: None },
                &mut out
            )
            .unwrap(),
            0,
            "{out}"
        );
        let completed = execution::load(repo.path()).unwrap().unwrap();
        assert_eq!(
            completed.status,
            execution::ExecutionControlStatus::Completed
        );
        assert_eq!(
            completed.completion_evidence.unwrap().verification_run_hash,
            verified.content_hash
        );
        assert_eq!(env.completion_pr_candidates_call_count, 0);
        assert!(env.pr_ready_call_log.is_empty());
    }

    #[test]
    fn autonomous_completion_requires_explicit_pr_for_ambiguous_verified_head() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _session =
            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "completion-pr-ambiguous");
        let repo = tempfile::tempdir().unwrap();
        prepare(repo.path(), "completion-pr-ambiguous");
        let mut env = TestEnv::new(repo.path().into());
        seed_pr(&mut env, false, gwt_git::pr_status::PrState::Merged);
        let mut duplicate = env.completion_prs[&9001].clone();
        duplicate.inventory.number = 9002;
        duplicate.inventory.url = "https://github.com/o/r/pull/9002".into();
        env.completion_prs.insert(9002, duplicate);
        let mut out = String::new();
        let error = super::admit(
            &mut env,
            "completion-pr-ambiguous",
            Some(5034),
            None,
            &mut out,
        )
        .unwrap_err();
        assert!(
            error.contains("PR #9001") && error.contains("PR #9002") && error.contains("params.pr"),
            "{error}"
        );
        assert!(super::admit(
            &mut env,
            "completion-pr-ambiguous",
            Some(5034),
            Some(9001),
            &mut out
        )
        .unwrap()
        .is_some());
        env.completion_prs.get_mut(&9002).unwrap().head_sha = "unverified-head".into();
        let error = super::admit(
            &mut env,
            "completion-pr-ambiguous",
            Some(5034),
            Some(9002),
            &mut out,
        )
        .unwrap_err();
        assert!(error.contains("PR head differs"), "{error}");
        env.completion_prs
            .get_mut(&9002)
            .unwrap()
            .inventory
            .head_ref_name = "other-branch".into();
        let error = super::admit(
            &mut env,
            "completion-pr-ambiguous",
            Some(5034),
            Some(9002),
            &mut out,
        )
        .unwrap_err();
        assert!(error.contains("does not belong"), "{error}");
        assert_eq!(
            execution::load(repo.path()).unwrap().unwrap().status,
            execution::ExecutionControlStatus::Active
        );
        assert!(env.pr_ready_call_log.is_empty());
    }

    /// The reply of `execution.complete` called the way an agent calls it.
    fn complete(env: &mut TestEnv, params: serde_json::Value) -> (i32, String) {
        env.stdin = serde_json::json!({
            "schema_version": 1, "operation": "execution.complete", "params": params
        })
        .to_string();
        env.stdout.clear();
        let code = crate::cli::json_envelope::dispatch(env, "gwtd");
        (code, String::from_utf8(env.stdout.clone()).unwrap())
    }

    /// Fill the owner branch up to `count` with merged PRs newer than #9001, so
    /// a newest-first page that is full no longer reaches the delivery.
    fn seed_branch_history(env: &mut TestEnv, count: u64) {
        for number in 9002..9001 + count {
            let mut newer = env.completion_prs[&9001].clone();
            newer.inventory.number = number;
            newer.inventory.url = format!("https://github.com/o/r/pull/{number}");
            newer.head_sha = format!("newer-slice-{number}");
            env.completion_prs.insert(number, newer);
        }
        assert_eq!(env.completion_prs.len() as u64, count);
    }

    // execution-gate-removal AC-029
    #[test]
    fn execution_complete_settles_the_named_pr_on_a_branch_with_a_long_history() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let session_id = "completion-pr-long-history";
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, session_id);
        let other = tempfile::tempdir().unwrap();
        prepare(other.path(), "completion-pr-other-execution");
        let other_record = execution::record_contents(other.path()).unwrap();
        for count in [99, 100, 101, 104] {
            let repo = tempfile::tempdir().unwrap();
            prepare(repo.path(), session_id);
            // The Work already ended and no build lifecycle was ever started.
            let mut done = gwt_core::workspace_projection::WorkEvent::new(
                gwt_core::workspace_projection::WorkEventKind::Done,
                "work-completion-long-history",
                gwt_core::timestamp::UtcTimestamp::now(),
            );
            done.agent_session_id = Some(session_id.into());
            gwt_core::workspace_projection::record_workspace_work_event(repo.path(), done).unwrap();
            let mut env = TestEnv::new(repo.path().into());
            seed_pr(&mut env, false, PrState::Merged);
            seed_branch_history(&mut env, count);
            let active = execution::record_contents(repo.path()).unwrap();

            if count >= 100 {
                let (code, out) = complete(&mut env, serde_json::json!({}));
                assert_eq!(code, 2, "{count}: {out}");
                assert!(
                    out.contains("may be truncated")
                        && out.contains("execution.complete with params.pr:<number>")
                        && !out.contains("build.complete"),
                    "{count}: {out}"
                );
                assert_eq!(execution::record_contents(repo.path()).unwrap(), active);
                assert!(env.completion_pr_call_log.is_empty());
            }

            let params = if count >= 100 {
                serde_json::json!({"pr": 9001})
            } else {
                serde_json::json!({})
            };
            let (code, out) = complete(&mut env, params.clone());
            assert_eq!(code, 0, "{count}: {out}");
            assert_eq!(env.completion_pr_call_log, vec![9001]);
            let completed = execution::record_contents(repo.path()).unwrap();
            assert_eq!(
                execution::load(repo.path()).unwrap().unwrap().status,
                execution::ExecutionControlStatus::Completed
            );

            let (code, out) = complete(&mut env, params);
            assert_eq!(code, 0, "{count} replay: {out}");
            assert_eq!(execution::record_contents(repo.path()).unwrap(), completed);
        }
        assert_eq!(
            execution::record_contents(other.path()).unwrap(),
            other_record
        );
    }

    // execution-gate-removal AC-029
    #[test]
    fn execution_complete_refuses_a_named_pr_that_is_not_the_verified_delivery() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let session_id = "completion-pr-named-refusal";
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, session_id);
        let repo = tempfile::tempdir().unwrap();
        prepare(repo.path(), session_id);
        let mut env = TestEnv::new(repo.path().into());
        seed_pr(&mut env, false, PrState::Merged);
        seed_branch_history(&mut env, 104);
        env.completion_prs
            .get_mut(&9003)
            .unwrap()
            .inventory
            .head_ref_name = "other-branch".into();
        let active = execution::record_contents(repo.path()).unwrap();
        // 9002: not the verified head. 9003: another branch. 7777: not a PR of this
        // repository, which the read answers with no candidate.
        for (number, reason) in [
            (9002, "PR head differs from the verified HEAD"),
            (9003, "does not belong to the execution branch/repository"),
            (7777, "does not belong to the execution branch/repository"),
        ] {
            let (code, out) = complete(&mut env, serde_json::json!({"pr": number}));
            assert_eq!(code, 2, "{number}: {out}");
            assert!(out.contains(reason), "{number}: {out}");
            assert_eq!(execution::record_contents(repo.path()).unwrap(), active);
        }
    }

    // execution-gate-removal FR-035
    #[test]
    fn build_complete_without_a_build_says_the_execution_is_still_active() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let session_id = "completion-pr-no-build";
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, session_id);
        let _forward_url = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_URL_ENV);
        let _forward_token = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV);
        let _runtime = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
        let repo = tempfile::tempdir().unwrap();
        prepare(repo.path(), session_id);
        let mut env = TestEnv::new(repo.path().into());
        seed_pr(&mut env, false, PrState::Merged);
        let active = execution::record_contents(repo.path()).unwrap();
        for (spec, told) in [(5034, true), (5035, false)] {
            let mut out = String::new();
            let action = SkillStateAction::Complete {
                spec,
                pr: Some(9001),
            };
            let code = super::super::build::run(&mut env, action, &mut out).unwrap();
            assert_eq!(code, 0, "{spec}: {out}");
            assert_eq!(
                out.contains("still active")
                    && out.contains("through execution.complete; name the PR")
                    && out.contains("params.pr:<number> only when"),
                told,
                "{spec}: {out}"
            );
            assert_eq!(execution::record_contents(repo.path()).unwrap(), active);
        }
    }

    #[test]
    fn autonomous_completion_waits_for_merge_after_ready_handoff() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _session =
            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "completion-pr-positive");
        for (draft, state, ci_headed) in [
            (true, PrState::Open, false),
            (false, PrState::Open, false),
            (false, PrState::Open, true),
            (false, PrState::Merged, false),
            (false, PrState::Merged, true),
        ] {
            let repo = tempfile::tempdir().unwrap();
            prepare(repo.path(), "completion-pr-positive");
            let mut env = TestEnv::new(repo.path().into());
            seed_pr(&mut env, draft, state);
            if ci_headed {
                env.completion_prs.get_mut(&9001).unwrap().inventory.body =
                    "User Verification Result: n/a (autonomous)\nHeaded Evidence: CI\nAgent Visual Check: pending (CI headed)\n".into();
            }
            let mut out = String::new();
            if draft {
                use crate::cli::action_obligation::{self, ObligationKind};

                let session_id = "completion-pr-positive";
                assert!(
                    action_obligation::mark_from_prompt(repo.path(), session_id, "実装して",)
                        .unwrap()
                );
                let error = super::admit(&mut env, session_id, None, None, &mut out).unwrap_err();
                assert!(error.contains("canonical pr.ready gate refused"), "{error}");
                assert!(
                    out.contains("open action obligations [implementation]"),
                    "{out}"
                );
                assert!(env.pr_ready_call_log.is_empty());
                action_obligation::settle_kinds_best_effort(
                    repo.path(),
                    session_id,
                    &[ObligationKind::Implementation],
                    "fixture implementation complete",
                );
                out.clear();
                assert!(action_obligation::mark_from_prompt(
                    repo.path(),
                    session_id,
                    "PRを作成してください",
                )
                .unwrap());
                let error = super::admit(&mut env, session_id, None, None, &mut out).unwrap_err();
                assert!(
                    error.contains("wait for CI, auto-merge and confirmed merge"),
                    "{error}"
                );
                assert!(action_obligation::open_kinds(repo.path(), session_id).is_empty());
                out.clear();
            }
            let code = execution::run(
                &mut env,
                execution::ExecutionCommand::Complete { pr: None },
                &mut out,
            )
            .unwrap();
            assert_eq!(
                code,
                if state == PrState::Merged { 0 } else { 2 },
                "{draft} {state}: {out}"
            );
            assert_eq!(
                execution::load(repo.path()).unwrap().unwrap().status,
                if state == PrState::Merged {
                    execution::ExecutionControlStatus::Completed
                } else {
                    execution::ExecutionControlStatus::Active
                }
            );
            if state == PrState::Open {
                assert!(
                    out.contains("wait for CI, auto-merge and confirmed merge"),
                    "{out}"
                );
            }
            assert_eq!(
                env.pr_ready_call_log,
                if draft { vec![9001] } else { vec![] }
            );
            assert!(env.pr_create_call_log.is_empty());
            assert!(env.pr_edit_call_log.is_empty());
            assert!(env.pr_draft_call_log.is_empty());
            assert!(env.pr_update_branch_call_log.is_empty());
        }
    }

    #[test]
    fn autonomous_completion_rejects_remaining_owner_repairs_and_unmeasured_ui() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _session =
            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "completion-pr-repairs");
        let repo = tempfile::tempdir().unwrap();
        prepare(repo.path(), "completion-pr-repairs");
        for condition in [
            "red_ci",
            "conflict",
            "unresolved_review",
            "missing_visual",
            "head_drift",
            "unknown_review",
            "ui_without_headed",
        ] {
            let mut env = TestEnv::new(repo.path().into());
            seed_pr(&mut env, true, gwt_git::pr_status::PrState::Open);
            let pr = env.completion_prs.get_mut(&9001).unwrap();
            match condition {
                "red_ci" => pr.inventory.ci_status = "FAILURE".into(),
                "conflict" => pr.inventory.mergeable = "CONFLICTING".into(),
                "unresolved_review" => pr.inventory.unresolved_review_threads = Some(1),
                "missing_visual" => {
                    pr.inventory.body = "User Verification Result: n/a (autonomous)".into()
                }
                "head_drift" => pr.head_sha = "different-head".into(),
                "unknown_review" => pr.inventory.unresolved_review_threads = None,
                "ui_without_headed" => {
                    pr.inventory.body =
                        "User Verification Result: n/a (autonomous)\nAgent Visual Check: pass\n"
                            .into()
                }
                _ => unreachable!(),
            }
            let mut out = String::new();
            assert_eq!(
                execution::run(
                    &mut env,
                    execution::ExecutionCommand::Complete { pr: None },
                    &mut out
                )
                .unwrap(),
                2,
                "{condition}: {out}"
            );
            assert!(
                out.contains("PR #9001") && out.contains("retry completion"),
                "{condition}: {out}"
            );
            assert_eq!(
                execution::load(repo.path()).unwrap().unwrap().status,
                execution::ExecutionControlStatus::Active
            );
            assert!(env.pr_ready_call_log.is_empty(), "{condition}");
        }
    }

    #[test]
    fn manual_completion_keeps_existing_no_pr_contract() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _session =
            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "completion-pr-manual");
        let repo = tempfile::tempdir().unwrap();
        prepare(repo.path(), "completion-pr-manual");
        let path = gwt_core::paths::gwt_sessions_dir().join("completion-pr-manual.toml");
        let mut session = gwt_agent::Session::load(&path).unwrap();
        session.launch_route = gwt_agent::LaunchRoute::Manual;
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let mut env = TestEnv::new(repo.path().into());
        let mut out = String::new();
        assert_eq!(
            execution::run(
                &mut env,
                execution::ExecutionCommand::Complete { pr: None },
                &mut out
            )
            .unwrap(),
            0,
            "{out}"
        );
        assert_eq!(env.pr_current_call_count, 0);
    }

    #[test]
    fn autonomous_completion_rejects_head_drift_during_ready_handoff() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "completion-pr-race");
        let repo = tempfile::tempdir().unwrap();
        prepare(repo.path(), "completion-pr-race");
        let mut env = TestEnv::new(repo.path().into());
        seed_pr(&mut env, true, gwt_git::pr_status::PrState::Open);
        let mut changed = env.completion_prs[&9001].clone();
        changed.head_sha = "pushed-during-ready".into();
        env.completion_prs_after_ready.insert(9001, changed);
        let mut out = String::new();
        assert_eq!(
            execution::run(
                &mut env,
                execution::ExecutionCommand::Complete { pr: None },
                &mut out
            )
            .unwrap(),
            2,
            "{out}"
        );
        assert_eq!(
            execution::load(repo.path()).unwrap().unwrap().status,
            execution::ExecutionControlStatus::Active
        );
    }

    #[test]
    fn autonomous_build_without_execution_record_stays_active() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _session =
            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "completion-pr-legacy-build");
        let _forward_url = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_URL_ENV);
        let _forward_token = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV);
        let _runtime = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
        let repo = tempfile::tempdir().unwrap();
        prepare(repo.path(), "completion-pr-legacy-build");
        std::fs::remove_file(execution::state_path(repo.path())).unwrap();
        std::fs::remove_file(
            super::super::trusted_store::trusted_dir_for_worktree(repo.path())
                .unwrap()
                .join("execution-control.json"),
        )
        .unwrap();
        gwt_core::skill_state::save(
            repo.path(),
            "build-spec",
            &gwt_core::skill_state::SkillState {
                conversation_id: None,
                start_evidence: None,
                active: true,
                owner_spec: Some(5034),
                started_at: gwt_core::timestamp::UtcTimestamp::now(),
                phase: None,
                session_id: "completion-pr-legacy-build".into(),
            },
        )
        .unwrap();
        let mut env = TestEnv::new(repo.path().into());
        let mut out = String::new();
        assert_eq!(
            super::super::build::run(
                &mut env,
                SkillStateAction::Complete {
                    spec: 5034,
                    pr: None
                },
                &mut out
            )
            .unwrap(),
            2,
            "{out}"
        );
        assert!(
            gwt_core::skill_state::load(repo.path(), "build-spec")
                .unwrap()
                .unwrap()
                .active
        );
    }

    #[test]
    fn autonomous_completion_rechecks_ready_state_and_gates_at_unchanged_head() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _session = ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "completion-pr-ready-state-race",
        );
        for condition in [
            "closed",
            "red_ci",
            "unresolved_review",
            "missing_visual",
            "still_draft",
        ] {
            let repo = tempfile::tempdir().unwrap();
            prepare(repo.path(), "completion-pr-ready-state-race");
            let mut env = TestEnv::new(repo.path().into());
            seed_pr(&mut env, true, gwt_git::pr_status::PrState::Open);
            let mut changed = env.completion_prs[&9001].clone();
            changed.inventory.is_draft = false;
            match condition {
                "closed" => changed.state = gwt_git::pr_status::PrState::Closed,
                "red_ci" => changed.inventory.ci_status = "FAILURE".into(),
                "unresolved_review" => changed.inventory.unresolved_review_threads = Some(1),
                "missing_visual" => changed.inventory.body.clear(),
                "still_draft" => changed.inventory.is_draft = true,
                _ => unreachable!(),
            }
            env.completion_prs_after_ready.insert(9001, changed);
            let mut out = String::new();
            assert_eq!(
                execution::run(
                    &mut env,
                    execution::ExecutionCommand::Complete { pr: None },
                    &mut out
                )
                .unwrap(),
                2,
                "{condition}: {out}"
            );
            assert_eq!(
                execution::load(repo.path()).unwrap().unwrap().status,
                execution::ExecutionControlStatus::Active
            );
        }
    }

    #[test]
    fn autonomous_execution_without_pr_stays_active() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _session =
            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "completion-pr-execution");
        let repo = tempfile::tempdir().unwrap();
        prepare(repo.path(), "completion-pr-execution");
        let mut env = TestEnv::new(repo.path().into());
        let mut out = String::new();
        let code = execution::run(
            &mut env,
            execution::ExecutionCommand::Complete { pr: None },
            &mut out,
        )
        .unwrap();
        assert_eq!(code, 2, "{out}");
        assert!(out.contains("PR"), "{out}");
        assert_eq!(
            execution::load(repo.path()).unwrap().unwrap().status,
            execution::ExecutionControlStatus::Active
        );
        assert!(env.pr_ready_call_log.is_empty());
    }

    #[test]
    fn autonomous_build_without_pr_keeps_lifecycle_active() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "completion-pr-build");
        let repo = tempfile::tempdir().unwrap();
        prepare(repo.path(), "completion-pr-build");
        let state = gwt_core::skill_state::SkillState {
            conversation_id: None,
            start_evidence: None,
            active: true,
            owner_spec: Some(5034),
            started_at: gwt_core::timestamp::UtcTimestamp::now(),
            phase: None,
            session_id: "completion-pr-build".into(),
        };
        gwt_core::skill_state::save(repo.path(), "build-spec", &state).unwrap();
        let mut env = TestEnv::new(repo.path().into());
        let mut out = String::new();
        let code = super::super::build::run(
            &mut env,
            SkillStateAction::Complete {
                spec: 5034,
                pr: None,
            },
            &mut out,
        )
        .unwrap();
        assert_eq!(code, 2, "{out}");
        assert!(out.contains("PR"), "{out}");
        assert!(
            gwt_core::skill_state::load(repo.path(), "build-spec")
                .unwrap()
                .unwrap()
                .active
        );
        assert_eq!(
            execution::load(env.repo_path()).unwrap().unwrap().status,
            execution::ExecutionControlStatus::Active
        );

        seed_pr(&mut env, false, PrState::Open);
        out.clear();
        let code = super::super::build::run(
            &mut env,
            SkillStateAction::Complete {
                spec: 5034,
                pr: None,
            },
            &mut out,
        )
        .unwrap();
        assert_eq!(code, 2, "{out}");
        assert!(
            out.contains("wait for CI, auto-merge and confirmed merge"),
            "{out}"
        );
        assert!(
            gwt_core::skill_state::load(repo.path(), "build-spec")
                .unwrap()
                .unwrap()
                .active
        );
        assert_eq!(
            execution::load(repo.path()).unwrap().unwrap().status,
            execution::ExecutionControlStatus::Active
        );
    }
}
