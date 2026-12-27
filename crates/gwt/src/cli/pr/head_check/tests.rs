use std::path::{Path, PathBuf};

use super::compare;

const HEAD_BRANCH: &str = "work/issue-4979";
const BASE_BRANCH: &str = "develop";

fn git(repo: &Path, args: &[&str]) -> String {
    let output = gwt_core::process::hidden_command("git")
        .args(["-c", "core.hooksPath=", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(repo)
        .output()
        .expect("spawn fixture git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("UTF-8 fixture git output")
        .trim()
        .to_string()
}

struct RemoteFixture {
    _home_guard: gwt_core::test_support::ScopedGwtHome,
    _root: tempfile::TempDir,
    verified_repo: PathBuf,
    other_clone: PathBuf,
    verified_head: String,
}

impl RemoteFixture {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("remote-head fixture");
        // Keep trusted checkpoints and their final record in the same store
        // while sibling tests rewrite the process HOME.
        let home_guard = gwt_core::test_support::ScopedGwtHome::set(root.path().join("home"));
        let remote = root.path().join("remote.git");
        let verified_repo = root.path().join("verified");
        let other_clone = root.path().join("other");
        git(
            root.path(),
            &[
                "init",
                "--bare",
                "--quiet",
                "--initial-branch=develop",
                remote.to_str().unwrap(),
            ],
        );
        git(
            root.path(),
            &[
                "clone",
                "--quiet",
                remote.to_str().unwrap(),
                verified_repo.to_str().unwrap(),
            ],
        );
        Self::configure(&verified_repo);
        std::fs::write(verified_repo.join("src.txt"), "verified source\n").unwrap();
        git(&verified_repo, &["add", "src.txt"]);
        git(
            &verified_repo,
            &["commit", "--quiet", "-m", "feat: seed base"],
        );
        git(
            &verified_repo,
            &["push", "--quiet", "-u", "origin", BASE_BRANCH],
        );
        git(&verified_repo, &["checkout", "--quiet", "-b", HEAD_BRANCH]);
        std::fs::write(verified_repo.join("feature.txt"), "verified feature\n").unwrap();
        git(&verified_repo, &["add", "feature.txt"]);
        git(
            &verified_repo,
            &["commit", "--quiet", "-m", "feat: verified work"],
        );
        git(
            &verified_repo,
            &["push", "--quiet", "-u", "origin", HEAD_BRANCH],
        );
        let verified_head = git(&verified_repo, &["rev-parse", "HEAD"]);
        git(
            root.path(),
            &[
                "clone",
                "--quiet",
                remote.to_str().unwrap(),
                other_clone.to_str().unwrap(),
            ],
        );
        Self::configure(&other_clone);
        git(&other_clone, &["checkout", "--quiet", HEAD_BRANCH]);
        Self {
            _home_guard: home_guard,
            _root: root,
            verified_repo,
            other_clone,
            verified_head,
        }
    }

    fn configure(repo: &Path) {
        git(repo, &["config", "user.name", "Remote Head Test"]);
        git(repo, &["config", "user.email", "remote-head@example.com"]);
    }

    fn commit_other(&self, path: &str, content: &str, subject: &str) -> String {
        let destination = self.other_clone.join(path);
        std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
        std::fs::write(destination, content).unwrap();
        git(&self.other_clone, &["add", "--", path]);
        git(&self.other_clone, &["commit", "--quiet", "-m", subject]);
        git(&self.other_clone, &["rev-parse", "HEAD"])
    }

    fn push_head(&self) {
        git(
            &self.other_clone,
            &["push", "--quiet", "origin", HEAD_BRANCH],
        );
    }

    fn sync_changed_base(&self) -> String {
        git(&self.other_clone, &["checkout", "--quiet", BASE_BRANCH]);
        let base_head = self.commit_other("base.txt", "new base source\n", "feat: base update");
        git(
            &self.other_clone,
            &["push", "--quiet", "origin", BASE_BRANCH],
        );
        git(&self.other_clone, &["checkout", "--quiet", HEAD_BRANCH]);
        git(
            &self.other_clone,
            &[
                "merge",
                "--quiet",
                "--no-ff",
                "-m",
                "chore: sync base",
                BASE_BRANCH,
            ],
        );
        self.push_head();
        base_head
    }

    fn check(&self) -> super::HeadCheck {
        compare(
            &self.verified_repo,
            "origin",
            HEAD_BRANCH,
            BASE_BRANCH,
            &self.verified_head,
        )
        .expect("compare the remote snapshot")
    }

    fn canonical_record(&self) -> crate::cli::verification_record::VerificationRunRecord {
        use crate::cli::verification_record as verification;
        let commands = vec!["git --version".to_string()];
        verification::save_plan(
            &self.verified_repo,
            &verification::VerificationPlanData {
                format_version: None,
                session_id: "head-check-read-session".to_string(),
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
            }
            .into(),
        )
        .unwrap();
        verification::run_verification(&self.verified_repo, "head-check-read-session", &commands)
            .unwrap()
            .0
    }

    fn read_check(&self) -> (i32, serde_json::Value) {
        let command = crate::cli::pr::parse(&[
            "head-check".to_string(),
            BASE_BRANCH.to_string(),
            HEAD_BRANCH.to_string(),
        ])
        .expect("parse the independent head diagnostic");
        let mut env = crate::cli::TestEnv::new(self.verified_repo.clone());
        let mut output = String::new();
        let code = crate::cli::pr::run(&mut env, command, &mut output).unwrap();
        assert!(env.pr_create_call_log.is_empty());
        assert!(env.pr_edit_call_log.is_empty());
        assert!(env.pr_comments.is_empty());
        (code, serde_json::from_str(&output).unwrap())
    }

    fn view(&self) -> String {
        self.view_for_base(Some(BASE_BRANCH))
    }

    fn view_for_base(&self, base: Option<&str>) -> String {
        self.view_from(base, None).0
    }

    /// The view, and what it asked for besides the PR itself.
    fn view_from(&self, base: Option<&str>, head: Option<&str>) -> (String, crate::cli::TestEnv) {
        let mut env = crate::cli::TestEnv::new(self.verified_repo.clone());
        let value = serde_json::json!({
            "number": 5278, "title": "fix: bookkeeping freshness",
            "url": "https://example.invalid/pull/5278", "state": "OPEN",
            "headRefName": HEAD_BRANCH, "baseRefName": BASE_BRANCH,
        });
        let pr = gwt_git::pr_status::parse_pr_status_json(&value.to_string()).unwrap();
        env.seed_current_pr(Some(pr.clone()));
        env.seed_pr(5278, pr);
        let check = self.check();
        if let Some(base) = base {
            let mut inventory = gwt_git::pr_status::parse_pr_inventory_json(
                &format!("[{value}]"),
                gwt_core::timestamp::UtcTimestamp::now(),
            )
            .unwrap()
            .remove(0);
            inventory.base_ref_name = base.to_string();
            env.completion_prs.insert(
                5278,
                gwt_git::pr_status::PrCompletionSnapshot {
                    state: gwt_git::pr_status::PrState::Open,
                    head_sha: check.remote_head.clone(),
                    inventory,
                },
            );
        }
        env.pr_quarantine_contexts.insert(
            5278,
            crate::cli::pr::PrQuarantineContext {
                number: 5278,
                body: check.body_note().unwrap(),
                comments: Vec::new(),
            },
        );
        if let Some(head) = head {
            env.open_head_repositories.insert(5278, head.into());
        }
        let mut out = String::new();
        assert_eq!(
            crate::cli::pr::run(
                &mut env,
                crate::cli::PrCommand::View { number: 5278 },
                &mut out
            )
            .unwrap(),
            0
        );
        (out, env)
    }
}

#[test]
fn remote_fixture_keeps_its_store_when_the_process_home_changes() {
    let _env = gwt_core::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _fixture = RemoteFixture::new();
    let home = gwt_core::paths::gwt_home();
    let moved = tempfile::tempdir().unwrap();
    // test-hygiene: allow-process-env #4072 asserts the fixture store pin survives a process HOME change
    let _home = gwt_core::test_support::ScopedEnvVar::set("HOME", moved.path());
    // test-hygiene: allow-process-env #4072 asserts the fixture store pin survives a process HOME change
    let _profile = gwt_core::test_support::ScopedEnvVar::set("USERPROFILE", moved.path());
    assert_eq!(gwt_core::paths::gwt_home(), home);
}

#[test]
fn source_identical_merge_cannot_hide_reverted_product_history() {
    let fixture = RemoteFixture::new();
    git(&fixture.other_clone, &["checkout", "-b", "side"]);
    let product = fixture.commit_other("src.txt", "unverified source\n", "fix: side product");
    git(&fixture.other_clone, &["revert", "--no-edit", &product]);
    git(&fixture.other_clone, &["checkout", HEAD_BRANCH]);
    git(
        &fixture.other_clone,
        &["merge", "--no-ff", "-m", "merge reverted side", "side"],
    );
    fixture.push_head();
    let check = fixture.check();
    assert_eq!(check.classification, "unverified_product");
    assert!(
        !crate::cli::verification_record::preserves_verified_head(
            &fixture.verified_repo,
            &fixture.verified_head,
            &check.remote_head
        ),
        "completion and fallback diagnostics must reject the same product history"
    );
}

fn changed_pr_base_fixture() -> RemoteFixture {
    let fixture = RemoteFixture::new();
    fixture.canonical_record();
    git(
        &fixture.other_clone,
        &["branch", "release", "origin/develop"],
    );
    git(&fixture.other_clone, &["push", "origin", "release"]);
    fixture.sync_changed_base();
    fixture
}

#[test]
fn view_uses_the_current_pr_base_instead_of_the_retained_base() {
    let fixture = changed_pr_base_fixture();
    let check = compare(
        &fixture.verified_repo,
        "origin",
        HEAD_BRANCH,
        "release",
        &fixture.verified_head,
    )
    .unwrap();
    assert_eq!(check.classification, "unverified_product");
    let view = fixture.view_for_base(Some("release"));
    assert!(view.contains("classification=unverified_product"), "{view}");
}

#[test]
fn view_does_not_reuse_the_retained_base_when_the_current_base_is_unavailable() {
    let fixture = changed_pr_base_fixture();
    let unavailable = fixture.view_for_base(None);
    assert!(
        unavailable.contains("classification=drift"),
        "an unavailable current base must not reuse the old base: {unavailable}"
    );
}

#[test]
fn view_distinguishes_unprovable_from_matching_fresh_heads() {
    use crate::cli::verification_record as verification;
    let fixture = RemoteFixture::new();
    let record = fixture.canonical_record();
    let matched = fixture.view();
    assert!(matched.contains("classification=matched"), "{matched}");
    assert!(
        matched.contains("local_verification_fresh=true"),
        "{matched}"
    );
    assert!(!matched.contains("PR head drift detected"), "{matched}");

    // ls-remote still succeeds, but fetch cannot prove the comparison.
    git(
        &fixture.verified_repo,
        &["config", "fetch.output", "invalid"],
    );
    let check = fixture.check();
    assert_eq!(check.classification, "unprovable");
    assert_eq!(check.remote_head, fixture.verified_head);
    assert_eq!(
        git(
            &fixture.verified_repo,
            &["rev-parse", "HEAD", "@{upstream}"]
        ),
        format!("{}\n{}", fixture.verified_head, fixture.verified_head)
    );
    let out = fixture.view();
    assert!(out.contains("classification=unprovable"), "{out}");
    assert!(out.contains("local_verification_fresh=true"), "{out}");
    assert!(out.contains("drift has not been established"), "{out}");
    assert!(!out.contains("PR head drift detected"), "{out}");
    assert!(!out.contains("fast-forward"), "{out}");
    assert!(!out.contains("rerun verify.plan / verify.run"), "{out}");
    assert_eq!(
        verification::load(&fixture.verified_repo).unwrap().unwrap(),
        record,
        "diagnostics must preserve the original verification evidence"
    );
}

#[test]
fn all_four_routes_share_the_bookkeeping_freshness_rule() {
    // AC-5 is also an architecture contract: paired behavioral tests would
    // still pass if a later change copied the exception into another gate.
    let verification = include_str!("../../verification_record.rs");
    assert!(verification.contains("hasher.update(verification_head("));
    assert!(verification
        .contains("verification_head(&worktree, verified) == verification_head(&worktree, head)"));
    assert!(include_str!("../mod.rs").contains("verification_record::preserves_verified_head("));
    assert!(
        include_str!("../head_check.rs").contains("verification_record::preserves_verified_head(")
    );
    assert!(
        include_str!("../../completion_pr.rs").contains("verification::preserves_verified_head(")
    );
}

fn assert_heads_agree_across_view_head_check_and_freshness(product: bool) {
    use crate::cli::verification_record as verification;
    let fixture = RemoteFixture::new();
    let record = fixture.canonical_record();
    let digest = "ab".repeat(32);
    fixture.commit_other(
        &format!(".gwt/work/events/ab/{digest}.jsonl"),
        "{}\n",
        "chore(work): receipt",
    );
    fixture.push_head();
    if product {
        fixture.commit_other("src.txt", "unverified source\n", "fix: product");
        fixture.push_head();
    }
    git(&fixture.verified_repo, &["fetch", "origin", HEAD_BRANCH]);
    git(
        &fixture.verified_repo,
        &["merge", "--ff-only", &format!("origin/{HEAD_BRANCH}")],
    );
    let (code, report) = fixture.read_check();
    assert_eq!(code, 0, "{report}");
    let classification = if product {
        "unverified_product"
    } else {
        "bookkeeping_or_base_sync"
    };
    assert_eq!(report["classification"], classification);
    assert_eq!(report["local_verification_fresh"], !product);
    let out = fixture.view();
    assert!(
        out.contains(&format!("classification={classification}")),
        "{out}"
    );
    assert!(
        out.contains(&format!("local_verification_fresh={}", !product)),
        "{out}"
    );
    assert_eq!(out.contains("PR head drift detected"), product, "{out}");
    assert_eq!(out.contains("fast-forward locally"), product, "{out}");
    assert_eq!(
        out.contains("rerun verify.plan / verify.run"),
        product,
        "{out}"
    );
    let unavailable = fixture.view_for_base(None);
    assert_eq!(unavailable.contains("PR head drift detected"), product,
        "canonical shards remain provable without a live base, while product history stays protected: {unavailable}");
    assert_eq!(
        verification::load(&fixture.verified_repo).unwrap().unwrap(),
        record,
        "diagnostics must preserve the original verification evidence"
    );
}

#[test]
fn bookkeeping_heads_agree_across_view_head_check_and_freshness() {
    assert_heads_agree_across_view_head_check_and_freshness(false);
}

#[test]
fn product_heads_agree_across_view_head_check_and_freshness() {
    assert_heads_agree_across_view_head_check_and_freshness(true);
}

fn stale_base_sync_fixture() -> (
    RemoteFixture,
    crate::cli::verification_record::VerificationRunRecord,
    String,
) {
    let fixture = RemoteFixture::new();
    let record = fixture.canonical_record();
    fixture.sync_changed_base();
    git(&fixture.verified_repo, &["fetch", "origin", HEAD_BRANCH]);
    git(
        &fixture.verified_repo,
        &["merge", "--ff-only", &format!("origin/{HEAD_BRANCH}")],
    );
    let local_head = git(&fixture.verified_repo, &["rev-parse", "HEAD"]);
    (fixture, record, local_head)
}

#[test]
fn head_check_read_diagnoses_stale_base_sync_without_refreshing_evidence() {
    use crate::cli::verification_record as verification;
    let (fixture, record, local_head) = stale_base_sync_fixture();
    let (code, report) = fixture.read_check();
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["canonical_record_state"], "passed");
    assert_eq!(report["record_id"], record.record_id);
    assert_eq!(report["verified_head"], fixture.verified_head);
    assert_eq!(report["local_head"], local_head);
    assert_eq!(report["compared_head"], "remote_head");
    assert_eq!(report["classification"], "bookkeeping_or_base_sync");
    assert_eq!(report["local_verification_fresh"], false);
    assert_eq!(report["diagnostic_only"], true);
    assert_eq!(report["product_commits"], serde_json::json!([]));
    assert_eq!(
        verification::load(&fixture.verified_repo).unwrap().unwrap(),
        record
    );
    assert_eq!(
        git(&fixture.verified_repo, &["rev-parse", "HEAD"]),
        local_head
    );
}

#[test]
fn head_check_read_diagnoses_product_after_stale_base_sync_without_refreshing_evidence() {
    use crate::cli::verification_record as verification;
    let (fixture, record, local_head) = stale_base_sync_fixture();
    let product_commit = fixture.commit_other("src.txt", "unverified source\n", "fix: product");
    fixture.push_head();
    let (code, report) = fixture.read_check();
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["classification"], "unverified_product");
    assert_eq!(
        report["product_commits"],
        serde_json::json!([product_commit])
    );
    assert_eq!(report["product_files"], serde_json::json!(["src.txt"]));
    assert_eq!(
        verification::load(&fixture.verified_repo).unwrap().unwrap(),
        record
    );
    assert_eq!(
        git(&fixture.verified_repo, &["rev-parse", "HEAD"]),
        local_head
    );
}

#[test]
fn head_check_read_refuses_missing_failed_and_corrupt_records() {
    use crate::cli::verification_record as verification;
    let fixture = RemoteFixture::new();
    let (code, report) = fixture.read_check();
    assert_eq!(code, 2);
    assert_eq!(report["canonical_record_state"], "missing");
    assert_eq!(report["classification"], "unprovable");
    assert_eq!(report["local_verification_fresh"], false);

    let mut record = fixture.canonical_record();
    record.all_passed = false;
    record.commands[0].exit_code = 1;
    verification::save(&fixture.verified_repo, &record).unwrap();
    let (code, report) = fixture.read_check();
    assert_eq!(code, 2);
    assert_eq!(report["canonical_record_state"], "failed");
    assert_eq!(report["classification"], "unprovable");

    record = verification::load(&fixture.verified_repo).unwrap().unwrap();
    record.record_id = "corrupt-record".to_string();
    crate::cli::trusted_store::write(
        &fixture.verified_repo,
        "verification-run.json",
        &serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
    let (code, report) = fixture.read_check();
    assert_eq!(code, 2);
    assert_eq!(report["canonical_record_state"], "integrity_failed");
    assert_eq!(report["classification"], "unprovable");
    assert_eq!(report["local_verification_fresh"], false);
}

#[test]
fn remote_only_product_commit_is_rejected_even_after_revert() {
    let fixture = RemoteFixture::new();
    assert!(
        fixture.check().allowed(),
        "the exact verified HEAD is allowed"
    );
    let product_commit =
        fixture.commit_other("src.txt", "unverified source\n", "fix: remote product");
    fixture.push_head();

    let check = fixture.check();
    assert!(
        !check.allowed(),
        "remote-only product must require verification"
    );
    assert_eq!(check.verified_head, fixture.verified_head);
    assert_eq!(check.remote_head, product_commit);
    assert!(check
        .product_commits
        .iter()
        .any(|commit| commit.contains(&product_commit)));
    assert!(check.product_files.iter().any(|path| path == "src.txt"));
    let subdir = fixture.verified_repo.join("nested");
    std::fs::create_dir(&subdir).unwrap();
    let nested = compare(
        &subdir,
        "origin",
        HEAD_BRANCH,
        BASE_BRANCH,
        &fixture.verified_head,
    )
    .unwrap();
    assert!(
        !nested.allowed(),
        "the caller's cwd must not hide product changes"
    );
    assert_eq!(nested.product_commits, check.product_commits);
    assert_eq!(nested.product_files, check.product_files);
    assert_eq!(
        git(&fixture.verified_repo, &["rev-parse", "HEAD"]),
        fixture.verified_head
    );

    git(
        &fixture.other_clone,
        &["revert", "--no-edit", &product_commit],
    );
    fixture.push_head();
    let reverted = fixture.check();
    assert!(
        !reverted.allowed(),
        "a revert must not hide unverified product history"
    );
    assert!(reverted
        .product_commits
        .iter()
        .any(|commit| commit.contains(&product_commit)));
    assert!(reverted.product_files.iter().any(|path| path == "src.txt"));
}

#[test]
fn remote_only_gwt_bookkeeping_is_allowed() {
    let fixture = RemoteFixture::new();
    let remote_head =
        fixture.commit_other(".gwt/work/status.json", "{}\n", "chore(work): bookkeeping");
    fixture.push_head();

    let check = fixture.check();
    assert!(
        check.allowed(),
        "bookkeeping alone must not require product verification"
    );
    assert_eq!(check.remote_head, remote_head);
    assert!(check.product_commits.is_empty());
    assert!(check.product_files.is_empty());
    assert_eq!(
        git(&fixture.verified_repo, &["rev-parse", "HEAD"]),
        fixture.verified_head
    );
}

#[test]
fn source_changing_base_sync_alone_is_allowed() {
    let fixture = RemoteFixture::new();
    let base_head = fixture.sync_changed_base();

    let check = fixture.check();
    assert!(
        check.allowed(),
        "source already in the PR base is a permitted base sync"
    );
    assert_eq!(check.base_head, base_head);
    assert!(check.product_commits.is_empty());
    assert!(check.product_files.is_empty());
    assert_eq!(
        git(&fixture.verified_repo, &["rev-parse", "HEAD"]),
        fixture.verified_head
    );
}

#[test]
fn base_sync_does_not_hide_a_remote_only_product_commit() {
    let fixture = RemoteFixture::new();
    let product_commit =
        fixture.commit_other("src.txt", "unverified source\n", "fix: remote product");
    fixture.sync_changed_base();

    let check = fixture.check();
    assert!(
        !check.allowed(),
        "a base merge must not exempt an unverified product parent"
    );
    assert!(check
        .product_commits
        .iter()
        .any(|commit| commit.contains(&product_commit)));
    assert!(check.product_files.iter().any(|path| path == "src.txt"));
    assert!(!check.product_files.iter().any(|path| path == "base.txt"));
}

#[test]
fn later_merge_cannot_hide_an_unverified_product_merge_resolution() {
    let fixture = RemoteFixture::new();
    let side_branch = "bookkeeping-side";
    git(
        &fixture.other_clone,
        &["checkout", "--quiet", "-b", side_branch],
    );
    fixture.commit_other(
        ".gwt/side.txt",
        "first side update\n",
        "chore(work): side update",
    );
    git(&fixture.other_clone, &["checkout", "--quiet", HEAD_BRANCH]);
    fixture.commit_other(".gwt/head.txt", "head update\n", "chore(work): head update");
    git(
        &fixture.other_clone,
        &["merge", "--quiet", "--no-ff", "--no-commit", side_branch],
    );
    let product_merge = fixture.commit_other(
        "src.txt",
        "unverified merge resolution\n",
        "fix: product merge resolution",
    );

    git(&fixture.other_clone, &["checkout", "--quiet", side_branch]);
    fixture.commit_other(
        ".gwt/side.txt",
        "second side update\n",
        "chore(work): next side update",
    );
    git(&fixture.other_clone, &["checkout", "--quiet", HEAD_BRANCH]);
    git(
        &fixture.other_clone,
        &["merge", "--quiet", "--no-ff", "--no-commit", side_branch],
    );
    let original_source = std::fs::read_to_string(fixture.verified_repo.join("src.txt")).unwrap();
    fixture.commit_other(
        "src.txt",
        &original_source,
        "fix: restore source during merge",
    );
    fixture.push_head();
    git(
        &fixture.other_clone,
        &[
            "diff",
            "--quiet",
            &fixture.verified_head,
            "HEAD",
            "--",
            "src.txt",
        ],
    );

    let check = fixture.check();
    assert!(
        !check.allowed(),
        "restoring source must not hide a product merge resolution"
    );
    assert!(check
        .product_commits
        .iter()
        .any(|commit| commit.contains(&product_merge)));
    assert!(check.product_files.iter().any(|path| path == "src.txt"));
}

#[test]
fn divergent_or_unavailable_remote_cannot_authorize_a_handoff() {
    let fixture = RemoteFixture::new();
    git(&fixture.other_clone, &["checkout", "--quiet", BASE_BRANCH]);
    fixture.commit_other("other.txt", "divergent source\n", "fix: unrelated branch");
    git(
        &fixture.other_clone,
        &[
            "push",
            "--quiet",
            "--force",
            "origin",
            &format!("HEAD:refs/heads/{HEAD_BRANCH}"),
        ],
    );
    if let Ok(check) = compare(
        &fixture.verified_repo,
        "origin",
        HEAD_BRANCH,
        BASE_BRANCH,
        &fixture.verified_head,
    ) {
        assert!(
            !check.allowed(),
            "divergent history cannot prove the verified snapshot"
        );
    }
    assert!(compare(
        &fixture.verified_repo,
        "missing-remote",
        HEAD_BRANCH,
        BASE_BRANCH,
        &fixture.verified_head,
    )
    .is_err());
}

#[test]
fn view_prefers_a_fresh_canonical_run_over_a_stale_body_marker() {
    // Issue #7356 / #6539: the PR body keeps the verified HEAD recorded at
    // creation. A later product fix re-verified by a fresh canonical run on
    // the PR branch must win over that historical marker.
    let fixture = RemoteFixture::new();
    fixture.canonical_record();
    std::fs::write(fixture.verified_repo.join("src.txt"), "fixed source\n").unwrap();
    git(&fixture.verified_repo, &["add", "src.txt"]);
    git(
        &fixture.verified_repo,
        &["commit", "--quiet", "-m", "fix: product follow-up"],
    );
    git(
        &fixture.verified_repo,
        &["push", "--quiet", "origin", HEAD_BRANCH],
    );
    let fresh_head = git(&fixture.verified_repo, &["rev-parse", "HEAD"]);
    let record = fixture.canonical_record();
    assert_eq!(record.verified_head.as_deref(), Some(fresh_head.as_str()));

    let out = fixture.view();
    assert!(
        out.contains(&format!("verified_head={fresh_head}")),
        "the fresh canonical head must be compared: {out}"
    );
    assert!(out.contains("classification=matched"), "{out}");
    assert!(out.contains("local_verification_fresh=true"), "{out}");
    assert!(!out.contains("PR head drift detected"), "{out}");
}

/// Agents repeat this view until the merge, so it asks GitHub once for the
/// comparison and again only where one answer cannot settle it.
#[test]
fn view_compares_an_open_pr_of_this_repository_with_one_read() {
    let fixture = RemoteFixture::new();
    fixture.canonical_record();
    let base = Some(BASE_BRANCH);

    let (own, asked) = fixture.view_from(base, Some("Owner/Repo"));
    assert!(own.contains("classification=matched"), "{own}");
    assert_eq!(asked.pr_view_call_log, [5278]);
    assert_eq!(asked.pr_current_call_count, 0);
    assert!(asked.completion_pr_call_log.is_empty());

    // The branch of a fork can have the same name, and a closed PR a successor.
    for head in [Some("someone/repo"), None] {
        let (other, asked) = fixture.view_from(base, head);
        assert_eq!(other, own);
        assert_eq!(asked.pr_current_call_count, 1);
    }
}

#[test]
fn one_pull_answer_holds_the_whole_comparison() {
    let pull = |state: &str, repo: serde_json::Value| {
        crate::cli::pr::gh::pr_head_read(&serde_json::json!({
            "state": state, "body": null,
            "head": { "ref": "work/a", "sha": "abc", "repo": repo },
            "base": { "ref": "release" },
        }))
    };
    let named = serde_json::json!({ "full_name": "owner/repo" });
    let open = pull("open", named.clone());
    assert_eq!(open.body, "");
    assert_eq!(open.head_sha.as_deref(), Some("abc"));
    assert_eq!(open.base_ref_name.as_deref(), Some("release"));
    assert_eq!(open.open_head_repository.as_deref(), Some("owner/repo"));
    assert_eq!(pull("closed", named).open_head_repository, None);
    // The fork is gone.
    let orphan = pull("open", serde_json::Value::Null);
    assert_eq!(orphan.open_head_repository, None);
}
