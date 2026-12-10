//! Integration tests for issue/spec command dispatch (SPEC-12 Phase 6).

use gwt::cli::{
    dispatch, parse_actions_args, parse_issue_args, parse_pr_args, should_dispatch_cli,
    ActionsCommand, ActionsRerunTarget, CliCommand, CliParseError, HookCommand, IssueCommand,
    LinkedPrSummary, PrCheckItem, PrChecksSummary, PrCommand, PrCreateCall, PrEditCall, PrReview,
    PrReviewThread, PrReviewThreadComment, TestEnv,
};
use gwt_git::PrStatus;
use gwt_github::{
    client::{CommentId, CommentSnapshot, IssueNumber, IssueSnapshot, IssueState, UpdatedAt},
    Cache, SectionName,
};
use tempfile::TempDir;

fn s(v: &str) -> String {
    v.to_string()
}

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(std::string::ToString::to_string).collect()
}

fn env_test_lock() -> gwt_core::test_support::EnvLockGuard {
    gwt_core::test_support::env_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

use gwt_core::test_support::ScopedEnvOverride;

// -----------------------------------------------------------------
// Argv parsing
// -----------------------------------------------------------------

#[test]
fn red_70_should_dispatch_cli_when_first_arg_is_cli_verb() {
    assert!(should_dispatch_cli(&argv(&["gwt", "issue"])));
    assert!(should_dispatch_cli(&argv(&["gwt", "issue", "spec", "42"])));
    assert!(should_dispatch_cli(&argv(&["gwt", "pr", "current"])));
    assert!(should_dispatch_cli(&argv(&[
        "gwt", "actions", "logs", "--run", "101"
    ])));
    assert!(should_dispatch_cli(&argv(&[
        "gwt",
        "hook",
        "runtime-state",
        "PreToolUse"
    ])));
    assert!(should_dispatch_cli(&argv(&[
        "gwt",
        "hook",
        "block-bash-policy"
    ])));
    assert!(should_dispatch_cli(&argv(&[
        "gwt",
        "hook",
        "workflow-policy"
    ])));
    assert!(should_dispatch_cli(&argv(&[
        "gwt",
        "hook",
        "event",
        "PreToolUse"
    ])));
    assert!(should_dispatch_cli(&argv(&[
        "gwt",
        "hook",
        "coordination-event",
        "SessionStart"
    ])));
    assert!(should_dispatch_cli(&argv(&[
        "gwt",
        "__internal",
        "daemon-hook",
        "forward"
    ])));
    assert!(!should_dispatch_cli(&argv(&["gwt"])));
    assert!(!should_dispatch_cli(&argv(&["gwt", "/some/repo/path"])));
}

#[test]
fn red_90_parse_hook_runtime_state() {
    use gwt::cli::parse_hook_args;
    let cmd = parse_hook_args(&[s("runtime-state"), s("PreToolUse")]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Hook(HookCommand::Run {
            name: "runtime-state".to_string(),
            rest: vec!["PreToolUse".to_string()],
        })
    );
}

#[test]
fn red_91_parse_hook_block_without_args() {
    use gwt::cli::parse_hook_args;
    let cmd = parse_hook_args(&[s("block-bash-policy")]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Hook(HookCommand::Run {
            name: "block-bash-policy".to_string(),
            rest: vec![],
        })
    );
}

#[test]
fn red_92_parse_hook_workflow_policy_without_args() {
    use gwt::cli::parse_hook_args;
    let cmd = parse_hook_args(&[s("workflow-policy")]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Hook(HookCommand::Run {
            name: "workflow-policy".to_string(),
            rest: vec![],
        })
    );
}

#[test]
fn red_92a_parse_hook_coordination_event() {
    use gwt::cli::parse_hook_args;
    let cmd = parse_hook_args(&[s("coordination-event"), s("SessionStart")]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Hook(HookCommand::Run {
            name: "coordination-event".to_string(),
            rest: vec!["SessionStart".to_string()],
        })
    );
}

#[test]
fn red_92b_parse_hook_event_dispatcher() {
    use gwt::cli::parse_hook_args;
    let cmd = parse_hook_args(&[s("event"), s("PreToolUse")]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Hook(HookCommand::Run {
            name: "event".to_string(),
            rest: vec!["PreToolUse".to_string()],
        })
    );
}

#[test]
fn red_93_parse_hook_empty_is_usage_error() {
    use gwt::cli::{parse_hook_args, CliParseError};
    let err = parse_hook_args(&[]).unwrap_err();
    assert!(matches!(err, CliParseError::Usage));
}

#[test]
fn dispatch_hook_runtime_state_without_env_is_silent_ok() {
    // T-025 (SPEC #1942): the old stub printed "not yet implemented"
    // and returned 0. The real handler now calls `runtime_state::handle`
    // in-process, which returns Ok(()) as a silent no-op when
    // `GWT_SESSION_RUNTIME_PATH` is unset. Same exit code, quieter stderr.
    let _env_lock = env_test_lock();
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    let _runtime_path = ScopedEnvOverride::unset("GWT_SESSION_RUNTIME_PATH");

    let code = dispatch(
        &mut env,
        &argv(&["gwt", "hook", "runtime-state", "PreToolUse"]),
    );

    assert_eq!(code, 0, "runtime-state with no env var should exit 0");
    let err_text = String::from_utf8(env.stderr.clone()).unwrap();
    assert!(
        err_text.is_empty(),
        "runtime-state no-op must not print to stderr, got {err_text:?}"
    );
    assert!(
        env.internal_command_call_log.is_empty(),
        "public hook dispatch must stay in-process"
    );
}

#[test]
fn dispatch_hook_unknown_name_exits_2() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    let code = dispatch(&mut env, &argv(&["gwt", "hook", "no-such-hook"]));
    assert_eq!(code, 2, "unknown hook should exit 2");
    let err_text = String::from_utf8(env.stderr.clone()).unwrap();
    assert!(
        err_text.contains("unknown hook 'no-such-hook'"),
        "stderr should name the unknown hook, got {err_text:?}"
    );
}

#[test]
fn dispatch_hook_runtime_state_missing_event_exits_2() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    let code = dispatch(&mut env, &argv(&["gwt", "hook", "runtime-state"]));
    assert_eq!(code, 2, "runtime-state without <event> should exit 2");
    let err_text = String::from_utf8(env.stderr.clone()).unwrap();
    assert!(
        err_text.contains("missing <event> argument"),
        "stderr should explain the missing argument, got {err_text:?}"
    );
}

#[test]
fn dispatch_hook_event_runs_in_process_without_stdout_noise() {
    let _env_lock = env_test_lock();
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    let _runtime_path = ScopedEnvOverride::unset("GWT_SESSION_RUNTIME_PATH");
    let _session_id = ScopedEnvOverride::unset("GWT_SESSION_ID");
    env.stdin = serde_json::json!({
        "tool_name": "Read",
        "tool_input": { "file_path": "Cargo.toml" }
    })
    .to_string();

    let code = dispatch(&mut env, &argv(&["gwt", "hook", "event", "PreToolUse"]));

    assert_eq!(code, 0, "PreToolUse read event should be allowed");
    assert_eq!(env.stdout, b"", "allowed PreToolUse must emit no stdout");
    assert_eq!(env.stderr, b"", "hook event must not leak diagnostics");
    assert!(
        env.internal_command_call_log.is_empty(),
        "public hook event dispatch must stay in-process"
    );
}

#[test]
fn dispatch_hook_coordination_event_missing_event_exits_2() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    let code = dispatch(&mut env, &argv(&["gwt", "hook", "coordination-event"]));
    assert_eq!(code, 2, "coordination-event without <event> should exit 2");
    let err_text = String::from_utf8(env.stderr.clone()).unwrap();
    assert!(
        err_text.contains("missing <event> argument"),
        "stderr should explain the missing argument, got {err_text:?}"
    );
}

#[test]
fn dispatch_internal_daemon_hook_runs_as_cli_helper() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    let code = dispatch(
        &mut env,
        &argv(&["gwt", "__internal", "daemon-hook", "forward"]),
    );
    assert_eq!(code, 0, "hidden daemon helper should stay on the CLI path");
    assert!(
        env.stderr.is_empty(),
        "daemon helper must not require GUI fallback, got stderr {:?}",
        String::from_utf8_lossy(&env.stderr)
    );
}

#[test]
fn red_71_parse_spec_read_all() {
    let cmd = parse_issue_args(&[s("spec"), s("42")]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Issue(IssueCommand::SpecReadAll { number: 42 })
    );
}

#[test]
fn red_72_parse_spec_read_section() {
    let cmd = parse_issue_args(&[s("spec"), s("42"), s("--section"), s("tasks")]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Issue(IssueCommand::SpecReadSection {
            number: 42,
            section: "tasks".into()
        })
    );
}

#[test]
fn red_73_parse_spec_edit_section() {
    let cmd = parse_issue_args(&[
        s("spec"),
        s("42"),
        s("--edit"),
        s("tasks"),
        s("-f"),
        s("/tmp/new.md"),
    ])
    .unwrap();
    assert_eq!(
        cmd,
        CliCommand::Issue(IssueCommand::SpecEditSection {
            number: 42,
            section: "tasks".into(),
            file: "/tmp/new.md".into()
        })
    );
}

#[test]
fn red_74_parse_spec_list_with_phase() {
    let cmd = parse_issue_args(&[s("spec"), s("list"), s("--phase"), s("implementation")]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Issue(IssueCommand::SpecList {
            phase: Some("implementation".into()),
            state: None
        })
    );
}

#[test]
fn red_75_parse_spec_list_with_state() {
    let cmd = parse_issue_args(&[s("spec"), s("list"), s("--state"), s("closed")]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Issue(IssueCommand::SpecList {
            phase: None,
            state: Some("closed".into())
        })
    );
}

#[test]
fn red_76_parse_missing_edit_file() {
    let err = parse_issue_args(&[s("spec"), s("42"), s("--edit"), s("tasks")]).unwrap_err();
    assert!(matches!(err, CliParseError::MissingFlag("-f")));
}

#[test]
fn red_77_parse_invalid_number() {
    let err = parse_issue_args(&[s("spec"), s("nope")]).unwrap_err();
    assert!(matches!(err, CliParseError::InvalidNumber(ref v) if v == "nope"));
}

#[test]
fn red_78_parse_unknown_subcommand() {
    let err = parse_issue_args(&[s("pull"), s("42")]).unwrap_err();
    assert!(matches!(err, CliParseError::UnknownSubcommand(_)));
}

#[test]
fn red_94_parse_issue_view() {
    let cmd = parse_issue_args(&[s("view"), s("42")]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Issue(IssueCommand::View {
            number: 42,
            refresh: false,
        })
    );
}

#[test]
fn red_94_parse_issue_comments_with_refresh() {
    let cmd = parse_issue_args(&[s("comments"), s("42"), s("--refresh")]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Issue(IssueCommand::Comments {
            number: 42,
            refresh: true,
        })
    );
}

#[test]
fn red_95_parse_issue_create() {
    let cmd = parse_issue_args(&[
        s("create"),
        s("--title"),
        s("Plain issue"),
        s("-f"),
        s("/tmp/body.md"),
        s("--label"),
        s("bug"),
    ])
    .unwrap();
    assert_eq!(
        cmd,
        CliCommand::Issue(IssueCommand::Create {
            title: "Plain issue".into(),
            file: "/tmp/body.md".into(),
            labels: vec!["bug".into()],
        })
    );
}

#[test]
fn red_96_parse_issue_comment() {
    let cmd = parse_issue_args(&[s("comment"), s("42"), s("-f"), s("/tmp/comment.md")]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Issue(IssueCommand::Comment {
            number: 42,
            file: "/tmp/comment.md".into(),
        })
    );
}

#[test]
fn red_96a_parse_issue_comment_rejects_trailing_args() {
    let err = parse_issue_args(&[
        s("comment"),
        s("42"),
        s("-f"),
        s("/tmp/comment.md"),
        s("extra"),
    ])
    .unwrap_err();
    assert!(matches!(err, CliParseError::Usage));
}

#[test]
fn red_103_parse_pr_current() {
    let cmd = parse_pr_args(&[s("current")]).unwrap();
    assert_eq!(cmd, CliCommand::Pr(PrCommand::Current));
}

#[test]
fn red_104_parse_pr_view() {
    let cmd = parse_pr_args(&[s("view"), s("42")]).unwrap();
    assert_eq!(cmd, CliCommand::Pr(PrCommand::View { number: 42 }));
}

#[test]
fn parse_pr_list() {
    let cmd = parse_pr_args(&[s("list")]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Pr(PrCommand::List {
            stale_after_hours: None,
            escalate_after_cycles: None,
            refresh: false,
            include: None,
            force_reason: None,
        })
    );
}

#[test]
fn red_104a_parse_pr_create() {
    let cmd = parse_pr_args(&[
        s("create"),
        s("--base"),
        s("develop"),
        s("--head"),
        s("feature/hooks"),
        s("--title"),
        s("feat(hooks): canonical pr.create operation"),
        s("-f"),
        s("/tmp/pr-body.md"),
        s("--label"),
        s("release"),
    ])
    .unwrap();
    assert_eq!(
        cmd,
        CliCommand::Pr(PrCommand::Create {
            base: "develop".into(),
            head: Some("feature/hooks".into()),
            title: "feat(hooks): canonical pr.create operation".into(),
            file: "/tmp/pr-body.md".into(),
            labels: vec!["release".into()],
            draft: false,
        })
    );
}

#[test]
fn pr_create_rejects_draft_and_draft_transition_is_removed() {
    let refused = parse_pr_args(&[
        s("create"),
        s("--base"),
        s("develop"),
        s("--title"),
        s("t"),
        s("-f"),
        s("/tmp/pr-body.md"),
        s("--draft"),
    ])
    .expect_err("Draft creation must be refused");
    assert!(
        refused.to_string().contains("Draft PRs are prohibited"),
        "{refused}"
    );
    assert!(parse_pr_args(&[s("draft"), s("42")]).is_err());
    assert_eq!(
        parse_pr_args(&[s("ready"), s("42")]).unwrap(),
        CliCommand::Pr(PrCommand::Ready { number: 42 })
    );
}

#[test]
fn red_104b_parse_pr_edit() {
    let cmd = parse_pr_args(&[
        s("edit"),
        s("42"),
        s("--title"),
        s("feat(hooks): updated title"),
        s("-f"),
        s("/tmp/pr-body.md"),
        s("--add-label"),
        s("release"),
    ])
    .unwrap();
    assert_eq!(
        cmd,
        CliCommand::Pr(PrCommand::Edit {
            number: 42,
            base: None,
            title: Some("feat(hooks): updated title".into()),
            file: Some("/tmp/pr-body.md".into()),
            add_labels: vec!["release".into()],
        })
    );
}

#[test]
fn issue_3693_pr_recovery_argv_accepts_base_only_edit_and_close() {
    assert!(parse_pr_args(&argv(&["edit", "42", "--base", "develop"])).is_ok());
    assert!(parse_pr_args(&argv(&["close", "42"])).is_ok());
    assert!(parse_pr_args(&argv(&["close", "42", "--comment", "Wrong base"])).is_ok());
    assert!(parse_pr_args(&argv(&["edit", "42", "--base", ""])).is_err());
    assert!(parse_pr_args(&argv(&["close", "42", "--comment"])).is_err());
}

#[test]
fn issue_3693_json_recovery_retargets_and_closes_wrong_base_pr() {
    let _lock = env_test_lock();
    let _session = ScopedEnvOverride::unset("GWT_SESSION_ID");
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    env.seed_pr(
        42,
        PrStatus {
            head_ref_name: "work/issue-3693".into(),
            check_counts: None,
            number: 42,
            title: "Wrong base PR".into(),
            state: gwt_git::pr_status::PrState::Open,
            url: "https://example.com/pr/42".into(),
            created_at: None,
            ci_status: "FAILURE".into(),
            mergeable: "MERGEABLE".into(),
            merge_state_status: "BLOCKED".into(),
            review_status: "UNKNOWN".into(),
        },
    );
    env.stdin = serde_json::json!({
        "schema_version": 1, "operation": "pr.edit",
        "params": {"number": 42, "base": "develop"}
    })
    .to_string();
    assert_eq!(dispatch(&mut env, &argv(&["gwtd"])), 0, "{:?}", env.stderr);
    assert_eq!(env.pr_edit_call_log.len(), 1);
    assert_eq!(env.pr_edit_call_log[0].base.as_deref(), Some("develop"));

    env.stdout.clear();
    env.stdin = serde_json::json!({
        "schema_version": 1, "operation": "pr.close",
        "params": {"number": 42, "comment": "Replaced after correcting the base"}
    })
    .to_string();
    assert_eq!(dispatch(&mut env, &argv(&["gwtd"])), 0, "{:?}", env.stderr);
    assert_eq!(
        gwt::cli::CliEnv::fetch_pr(&mut env, 42).unwrap().state,
        gwt_git::pr_status::PrState::Closed
    );
    assert_eq!(
        env.pr_comments,
        vec![(42, "Replaced after correcting the base".into())]
    );
    let response: serde_json::Value = serde_json::from_slice(&env.stdout).unwrap();
    assert_eq!(response["ok"], true);
    assert!(response["output"].as_str().unwrap().contains("[CLOSED]"));
}

#[test]
fn red_105_parse_pr_checks() {
    let cmd = parse_pr_args(&[s("checks"), s("42")]).unwrap();
    assert_eq!(cmd, CliCommand::Pr(PrCommand::Checks { number: 42 }));
}

#[test]
fn red_105a_parse_pr_comment() {
    let cmd = parse_pr_args(&[s("comment"), s("42"), s("-f"), s("/tmp/reply.md")]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Pr(PrCommand::Comment {
            number: 42,
            file: "/tmp/reply.md".into(),
        })
    );
}

#[test]
fn red_105b_parse_pr_reviews() {
    let cmd = parse_pr_args(&[s("reviews"), s("42")]).unwrap();
    assert_eq!(cmd, CliCommand::Pr(PrCommand::Reviews { number: 42 }));
}

#[test]
fn red_105c_parse_pr_review_threads() {
    let cmd = parse_pr_args(&[s("review-threads"), s("42")]).unwrap();
    assert_eq!(cmd, CliCommand::Pr(PrCommand::ReviewThreads { number: 42 }));
}

#[test]
fn red_105d_parse_pr_reply_and_resolve() {
    let cmd = parse_pr_args(&[
        s("review-threads"),
        s("reply-and-resolve"),
        s("42"),
        s("-f"),
        s("/tmp/reply.md"),
    ])
    .unwrap();
    assert_eq!(
        cmd,
        CliCommand::Pr(PrCommand::ReviewThreadsReplyAndResolve {
            number: 42,
            file: "/tmp/reply.md".into(),
        })
    );
}

#[test]
fn red_105e_parse_pr_fixed_arity_subcommands_reject_trailing_args() {
    let cases = [
        vec![s("current"), s("extra")],
        vec![s("view"), s("42"), s("extra")],
        vec![
            s("comment"),
            s("42"),
            s("-f"),
            s("/tmp/reply.md"),
            s("extra"),
        ],
        vec![s("reviews"), s("42"), s("extra")],
        vec![s("review-threads"), s("42"), s("extra")],
        vec![
            s("review-threads"),
            s("reply-and-resolve"),
            s("42"),
            s("-f"),
            s("/tmp/reply.md"),
            s("extra"),
        ],
        vec![s("checks"), s("42"), s("extra")],
    ];

    for args in cases {
        let err = parse_pr_args(&args).unwrap_err();
        assert!(
            matches!(err, CliParseError::Usage),
            "expected usage for {:?}, got {:?}",
            args,
            err
        );
    }
}

#[test]
fn red_106_parse_actions_logs() {
    let cmd = parse_actions_args(&[s("logs"), s("--run"), s("101")]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Actions(ActionsCommand::Logs { run_id: 101 })
    );
}

#[test]
fn red_107_parse_actions_job_logs() {
    let cmd = parse_actions_args(&[s("job-logs"), s("--job"), s("202")]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Actions(ActionsCommand::JobLogs {
            job_id: 202,
            failed_only: false,
            context_lines: 5,
        })
    );
    // Issue #4849 AC-2: the failures view and its context window.
    let cmd = parse_actions_args(&[
        s("job-logs"),
        s("--job"),
        s("202"),
        s("--failed-only"),
        s("--context"),
        s("2"),
    ])
    .unwrap();
    assert_eq!(
        cmd,
        CliCommand::Actions(ActionsCommand::JobLogs {
            job_id: 202,
            failed_only: true,
            context_lines: 2,
        })
    );
}

/// Issue #3515: `actions.rerun` is reachable from the argv transport too.
#[test]
fn parse_actions_rerun_targets() {
    assert_eq!(
        parse_actions_args(&[s("rerun"), s("--run"), s("303"), s("--failed")]).unwrap(),
        CliCommand::Actions(ActionsCommand::Rerun {
            target: ActionsRerunTarget::Run {
                run_id: 303,
                failed_only: true
            }
        })
    );
    assert_eq!(
        parse_actions_args(&[s("rerun"), s("--job"), s("404")]).unwrap(),
        CliCommand::Actions(ActionsCommand::Rerun {
            target: ActionsRerunTarget::Job { job_id: 404 }
        })
    );
}

#[test]
fn red_107a_parse_actions_rejects_trailing_args() {
    let err = parse_actions_args(&[s("logs"), s("--run"), s("101"), s("extra")]).unwrap_err();
    assert!(matches!(err, CliParseError::Usage));

    let err = parse_actions_args(&[s("job-logs"), s("--job"), s("202"), s("extra")]).unwrap_err();
    assert!(matches!(err, CliParseError::Usage));
}

// -----------------------------------------------------------------
// End-to-end dispatch (with FakeIssueClient via TestEnv)
// -----------------------------------------------------------------

fn mk_body_spec_and_tasks_in_body(spec: &str, tasks: &str) -> String {
    format!(
        "<!-- gwt-spec id=42 version=1 -->\n\
<!-- sections:\n\
spec=body\n\
tasks=body\n\
-->\n\
\n\
<!-- artifact:spec BEGIN -->\n\
{spec}\n\
<!-- artifact:spec END -->\n\
\n\
<!-- artifact:tasks BEGIN -->\n\
{tasks}\n\
<!-- artifact:tasks END -->\n"
    )
}

fn seed(env: &TestEnv, number: u64, spec: &str, tasks: &str) {
    let snapshot = IssueSnapshot {
        author_login: None,
        number: IssueNumber(number),
        title: format!("Spec {number}"),
        body: mk_body_spec_and_tasks_in_body(spec, tasks),
        labels: vec!["gwt-spec".to_string(), "phase/review".to_string()],
        state: IssueState::Open,
        updated_at: UpdatedAt::new("seeded"),
        comments: Vec::new(),
    };
    env.client.seed(snapshot);
}

#[test]
fn red_80_dispatch_spec_read_section() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    seed(&env, 42, "spec body", "tasks body");

    let code = dispatch(
        &mut env,
        &argv(&["gwt", "issue", "spec", "42", "--section", "tasks"]),
    );
    assert_eq!(code, 0);
    let out = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(out.contains("tasks body"));
}

#[test]
fn red_81_dispatch_spec_read_all_skips_missing() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    seed(&env, 42, "SPEC content", "- [ ] T-001");

    let code = dispatch(&mut env, &argv(&["gwt", "issue", "spec", "42"]));
    assert_eq!(code, 0);
    let out = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(out.contains("=== spec ==="));
    assert!(out.contains("SPEC content"));
    assert!(out.contains("=== tasks ==="));
    assert!(out.contains("- [ ] T-001"));
    // No plan section exists on this issue, so it must not show up.
    assert!(!out.contains("=== plan ==="));
}

#[test]
fn red_82_dispatch_spec_edit_section_from_file() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    seed(&env, 42, "spec body", "old tasks");
    env.files.insert(
        "/virtual/new.md".to_string(),
        "- [x] T-001 done".to_string(),
    );

    let code = dispatch(
        &mut env,
        &argv(&[
            "gwt",
            "issue",
            "spec",
            "42",
            "--edit",
            "tasks",
            "-f",
            "/virtual/new.md",
        ]),
    );
    assert_eq!(code, 0);

    // Verify the underlying client received a patch_body call that contains
    // the new tasks content.
    let log = env.client.call_log();
    assert!(log.iter().any(|l| l.starts_with("patch_body:#42")));
}

#[test]
fn red_83_dispatch_spec_list_filters_phase() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    // Seed three SPECs in different phases.
    env.client.seed(IssueSnapshot {
        author_login: None,
        number: IssueNumber(1),
        title: "draft one".to_string(),
        body: String::new(),
        labels: vec!["gwt-spec".to_string(), "phase/draft".to_string()],
        state: IssueState::Open,
        updated_at: UpdatedAt::new("t1"),
        comments: Vec::new(),
    });
    env.client.seed(IssueSnapshot {
        author_login: None,
        number: IssueNumber(2),
        title: "impl two".to_string(),
        body: String::new(),
        labels: vec!["gwt-spec".to_string(), "phase/implementation".to_string()],
        state: IssueState::Open,
        updated_at: UpdatedAt::new("t2"),
        comments: Vec::new(),
    });
    env.client.seed(IssueSnapshot {
        author_login: None,
        number: IssueNumber(3),
        title: "done three".to_string(),
        body: String::new(),
        labels: vec!["gwt-spec".to_string(), "phase/done".to_string()],
        state: IssueState::Closed,
        updated_at: UpdatedAt::new("t3"),
        comments: Vec::new(),
    });

    let code = dispatch(
        &mut env,
        &argv(&["gwt", "issue", "spec", "list", "--phase", "implementation"]),
    );
    assert_eq!(code, 0);
    let out = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(out.starts_with("Issue #2"), "{out}");
    assert!(out.contains("impl two"));
    assert!(!out.contains("draft one"));
    assert!(!out.contains("done three"));
}

#[test]
fn red_84_dispatch_invalid_usage_returns_nonzero() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    let code = dispatch(&mut env, &argv(&["gwt", "issue"]));
    assert_ne!(code, 0);
    let err = String::from_utf8(env.stderr.clone()).unwrap();
    assert!(err.contains("usage"));
}

#[test]
fn red_85_dispatch_section_not_found_errors() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    seed(&env, 42, "s", "t");
    let code = dispatch(
        &mut env,
        &argv(&["gwt", "issue", "spec", "42", "--section", "plan"]),
    );
    assert_ne!(code, 0);
    let err = String::from_utf8(env.stderr.clone()).unwrap();
    assert!(err.contains("plan"));
}

#[test]
fn red_86_dispatch_spec_create_json_from_stdin() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    env.stdin = r#"{
  "background": [
    "The CLI should accept structured SPEC input.",
    "Formatting must stay consistent across create and edit flows."
  ],
  "user_stories": [
    {
      "title": "Create a spec from JSON",
      "priority": "p0",
      "statement": "As an agent, I want to create a SPEC from JSON, so that formatting is generated consistently.",
      "acceptance_scenarios": [
        "Given structured JSON on stdin, when the command runs, then a canonical spec section is created."
      ]
    }
  ],
  "edge_cases": [
    "Unknown fields should not break parsing."
  ],
  "functional_requirements": [
    "Accept structured JSON input on stdin.",
    "Render canonical Markdown for the spec section."
  ],
  "non_functional_requirements": [
    "Keep the formatting rules in one place."
  ],
  "success_criteria": [
    "The created spec follows the canonical heading and numbering rules."
  ]
}"#
        .to_string();

    let code = dispatch(
        &mut env,
        &argv(&[
            "gwt",
            "issue",
            "spec",
            "create",
            "--json",
            "--title",
            "SPEC: JSON create flow",
        ]),
    );
    assert_eq!(code, 0);

    let spec = Cache::new(tmp.path().to_path_buf())
        .read_section(IssueNumber(1), &SectionName("spec".into()))
        .unwrap()
        .expect("spec section");
    assert!(spec.contains("# JSON create flow"));
    assert!(spec.contains("## Background"));
    assert!(spec.contains("## User Stories"));
    assert!(spec.contains("### US-1: Create a spec from JSON (P0)"));
    assert!(spec.contains("- **FR-001**: Accept structured JSON input on stdin."));
    assert!(spec.contains("- **NFR-001**: Keep the formatting rules in one place."));
    assert!(spec.contains(
        "- **SC-001**: The created spec follows the canonical heading and numbering rules."
    ));
}

#[test]
fn red_87_dispatch_spec_rename_updates_issue_title_and_cache() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    let snapshot = IssueSnapshot {
        author_login: None,
        number: IssueNumber(42),
        title: "SPEC-42: Old title".to_string(),
        body: mk_body_spec_and_tasks_in_body("# Old title", "- [ ] T-001"),
        labels: vec!["gwt-spec".to_string()],
        state: IssueState::Open,
        updated_at: UpdatedAt::new("seeded"),
        comments: Vec::new(),
    };
    env.client.seed(snapshot.clone());
    Cache::new(tmp.path().to_path_buf())
        .write_snapshot(&snapshot)
        .unwrap();

    let code = dispatch(
        &mut env,
        &argv(&[
            "gwt",
            "issue",
            "spec",
            "42",
            "--rename",
            "SPEC-42: New title",
        ]),
    );
    assert_eq!(code, 0);

    let cached = Cache::new(tmp.path().to_path_buf())
        .load_entry(IssueNumber(42))
        .expect("cache entry");
    assert_eq!(cached.snapshot.title, "SPEC-42: New title");
    assert!(env
        .client
        .call_log()
        .iter()
        .any(|entry| entry == "patch_title:#42"));
}

#[test]
fn red_88_dispatch_spec_create_help_prints_json_schema() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());

    let code = dispatch(
        &mut env,
        &argv(&["gwt", "issue", "spec", "create", "--help"]),
    );
    assert_eq!(code, 0);

    let out = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(out.contains("issue.spec.create"));
    assert!(out.contains("\"background\""));
    assert!(out.contains("\"user_stories\""));
    assert!(out.contains("\"functional_requirements\""));
    assert!(out.contains("\"success_criteria\""));
}

#[test]
fn red_89_dispatch_spec_edit_json_merges_named_sections() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    let existing_spec = r#"# Existing title

## Background

Old background paragraph.

## User Stories

### US-1: Keep existing story (P1)

As a user, I want the existing story to remain, so that partial updates are safe.

**Acceptance Scenarios:**

1. Given the old spec, when a partial update runs, then untouched sections remain.

## Functional Requirements

- **FR-001**: Keep untouched requirements intact.

## Success Criteria

- **SC-001**: Old success criterion.
"#;
    seed(&env, 42, existing_spec, "- [ ] T-001");
    env.files.insert(
        "/virtual/spec-update.json".to_string(),
        r#"{
  "background": [
    "New background paragraph."
  ],
  "success_criteria": [
    "Updated success criterion."
  ]
}"#
        .to_string(),
    );

    let code = dispatch(
        &mut env,
        &argv(&[
            "gwt",
            "issue",
            "spec",
            "42",
            "--edit",
            "spec",
            "--json",
            "-f",
            "/virtual/spec-update.json",
        ]),
    );
    assert_eq!(code, 0);

    let spec = Cache::new(tmp.path().to_path_buf())
        .read_section(IssueNumber(42), &SectionName("spec".into()))
        .unwrap()
        .expect("spec section");
    assert!(spec.contains("New background paragraph."));
    assert!(spec.contains("### US-1: Keep existing story (P1)"));
    assert!(spec.contains("- **SC-001**: Updated success criterion."));
    assert!(!spec.contains("Old success criterion."));
}

#[test]
fn red_89a_dispatch_spec_edit_json_replace_rewrites_spec_section() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    let existing_spec = r#"# Existing title

## Background

Old background paragraph.

## User Stories

### US-1: Old story (P1)

As a user, I want the old story, so that the old content exists.

**Acceptance Scenarios:**

1. Given the old spec, when replace is not used, then this story would remain.

## Functional Requirements

- **FR-001**: Old requirement.
"#;
    seed(&env, 42, existing_spec, "- [ ] T-001");
    env.files.insert(
        "/virtual/spec-replace.json".to_string(),
        r#"{
  "background": [
    "Replacement background."
  ],
  "user_stories": [
    {
      "title": "Replacement story",
      "priority": "P0",
      "statement": "As a user, I want the replacement story, so that the section is regenerated.",
      "acceptance_scenarios": [
        "Given replace mode, when the command runs, then the old sections disappear."
      ]
    }
  ]
}"#
        .to_string(),
    );

    let code = dispatch(
        &mut env,
        &argv(&[
            "gwt",
            "issue",
            "spec",
            "42",
            "--edit",
            "spec",
            "--json",
            "--replace",
            "-f",
            "/virtual/spec-replace.json",
        ]),
    );
    assert_eq!(code, 0);

    let spec = Cache::new(tmp.path().to_path_buf())
        .read_section(IssueNumber(42), &SectionName("spec".into()))
        .unwrap()
        .expect("spec section");
    assert!(spec.contains("Replacement background."));
    assert!(spec.contains("### US-1: Replacement story (P0)"));
    assert!(!spec.contains("Old requirement."));
    assert!(!spec.contains("Old story"));
}

#[test]
fn red_97_dispatch_issue_view_prefers_warm_cache() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    let snapshot = IssueSnapshot {
        author_login: None,
        number: IssueNumber(42),
        title: "Cached title".to_string(),
        body: "Cached body".to_string(),
        labels: vec!["bug".to_string()],
        state: IssueState::Open,
        updated_at: UpdatedAt::new("cached"),
        comments: Vec::new(),
    };
    let cache = Cache::new(tmp.path().to_path_buf());
    cache.write_snapshot(&snapshot).unwrap();
    assert!(cache
        .renew_validation_receipt_if_current(&snapshot)
        .unwrap()
        .renewed());
    env.client.seed(IssueSnapshot {
        title: "Fetched title".to_string(),
        updated_at: UpdatedAt::new("fetched"),
        ..snapshot
    });

    let code = dispatch(&mut env, &argv(&["gwt", "issue", "view", "42"]));
    assert_eq!(code, 0);

    let out = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(out.contains("Cached title"));
    assert!(out.contains("Cached body"));
    assert!(
        env.client.call_log().is_empty(),
        "warm cache path must not fetch, got {:?}",
        env.client.call_log()
    );
}

#[test]
fn red_98_dispatch_issue_view_refresh_fetches_and_rewrites_cache() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    let old_snapshot = IssueSnapshot {
        author_login: None,
        number: IssueNumber(42),
        title: "Old title".to_string(),
        body: "Old body".to_string(),
        labels: vec!["bug".to_string()],
        state: IssueState::Open,
        updated_at: UpdatedAt::new("old"),
        comments: Vec::new(),
    };
    let new_snapshot = IssueSnapshot {
        title: "New title".to_string(),
        body: "New body".to_string(),
        updated_at: UpdatedAt::new("new"),
        ..old_snapshot.clone()
    };
    Cache::new(tmp.path().to_path_buf())
        .write_snapshot(&old_snapshot)
        .unwrap();
    env.client.seed(new_snapshot);

    let code = dispatch(
        &mut env,
        &argv(&["gwt", "issue", "view", "42", "--refresh"]),
    );
    assert_eq!(code, 0);

    let out = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(out.contains("New title"));
    assert!(env
        .client
        .call_log()
        .iter()
        .any(|entry| entry == "fetch:#42"));

    let cached = Cache::new(tmp.path().to_path_buf())
        .load_entry(IssueNumber(42))
        .expect("cache entry");
    assert_eq!(cached.snapshot.title, "New title");
}

#[test]
fn red_99_dispatch_issue_comments_prefers_cache() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    let snapshot = IssueSnapshot {
        author_login: None,
        number: IssueNumber(42),
        title: "Issue".to_string(),
        body: "Body".to_string(),
        labels: vec![],
        state: IssueState::Open,
        updated_at: UpdatedAt::new("cached"),
        comments: vec![CommentSnapshot {
            id: CommentId(7),
            body: "Cached comment".to_string(),
            updated_at: UpdatedAt::new("cached"),
        }],
    };
    let cache = Cache::new(tmp.path().to_path_buf());
    cache.write_snapshot(&snapshot).unwrap();
    assert!(cache
        .renew_validation_receipt_if_current(&snapshot)
        .unwrap()
        .renewed());

    let code = dispatch(&mut env, &argv(&["gwt", "issue", "comments", "42"]));
    assert_eq!(code, 0);
    let out = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(out.contains("Cached comment"));
    assert!(env.client.call_log().is_empty());
}

#[test]
fn red_100_dispatch_issue_create_updates_cache() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    env.files.insert(
        "/virtual/body.md".to_string(),
        "Plain issue body".to_string(),
    );

    let code = dispatch(
        &mut env,
        &argv(&[
            "gwt",
            "issue",
            "create",
            "--title",
            "Plain issue",
            "-f",
            "/virtual/body.md",
            "--label",
            "bug",
        ]),
    );
    assert_eq!(code, 0);
    assert!(
        env.client
            .call_log()
            .iter()
            .any(|entry| entry.starts_with("create_issue:#")),
        "create_issue must be called, got {:?}",
        env.client.call_log()
    );

    let cached = Cache::new(tmp.path().to_path_buf())
        .load_entry(IssueNumber(1))
        .expect("created issue cached");
    assert_eq!(cached.snapshot.title, "Plain issue");
    assert_eq!(cached.snapshot.body, "Plain issue body");
}

#[test]
fn red_101_dispatch_issue_comment_refreshes_cache_after_write() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    env.files.insert(
        "/virtual/comment.md".to_string(),
        "New comment body".to_string(),
    );
    env.client.seed(IssueSnapshot {
        author_login: None,
        number: IssueNumber(42),
        title: "Issue".to_string(),
        body: "Body".to_string(),
        labels: vec![],
        state: IssueState::Open,
        updated_at: UpdatedAt::new("seed"),
        comments: Vec::new(),
    });

    let code = dispatch(
        &mut env,
        &argv(&["gwt", "issue", "comment", "42", "-f", "/virtual/comment.md"]),
    );
    assert_eq!(code, 0);

    let log = env.client.call_log();
    assert!(log.iter().any(|entry| entry == "create_comment:#42"));
    assert!(log.iter().any(|entry| entry == "fetch:#42"));

    let cached = Cache::new(tmp.path().to_path_buf())
        .load_entry(IssueNumber(42))
        .expect("updated cache");
    assert!(cached
        .snapshot
        .comments
        .iter()
        .any(|comment| comment.body == "New comment body"));
}

#[test]
fn red_102_dispatch_issue_linked_prs_is_cache_first() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    env.seed_linked_prs(
        42,
        vec![LinkedPrSummary {
            number: 10,
            title: "Cached linked PR".to_string(),
            state: "OPEN".to_string(),
            url: "https://example.com/pr/10".to_string(),
            will_close_target: true,
            merged_at: None,
        }],
    );

    let code = dispatch(
        &mut env,
        &argv(&["gwt", "issue", "linked-prs", "42", "--refresh"]),
    );
    assert_eq!(code, 0);
    assert_eq!(env.linked_pr_calls(), vec![42]);

    env.stdout.clear();
    env.clear_linked_pr_calls();
    env.seed_linked_prs(
        42,
        vec![LinkedPrSummary {
            number: 11,
            title: "Fresh linked PR".to_string(),
            state: "OPEN".to_string(),
            url: "https://example.com/pr/11".to_string(),
            will_close_target: true,
            merged_at: None,
        }],
    );

    let code = dispatch(&mut env, &argv(&["gwt", "issue", "linked-prs", "42"]));
    assert_eq!(code, 0);
    assert!(
        env.linked_pr_calls().is_empty(),
        "warm cache path must not re-fetch linked PRs"
    );
    let out = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(out.starts_with("PR #10"), "{out}");
    assert!(out.contains("Cached linked PR"));
    assert!(!out.contains("Fresh linked PR"));
}

#[test]
fn red_108_dispatch_pr_current_is_live_first() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    env.seed_current_pr(Some(PrStatus {
        head_ref_name: String::new(),
        check_counts: None,
        number: 77,
        title: "Current PR".to_string(),
        state: gwt_git::pr_status::PrState::Open,
        url: "https://example.com/pr/77".to_string(),
        created_at: None,
        ci_status: "SUCCESS".to_string(),
        mergeable: "MERGEABLE".to_string(),
        merge_state_status: "CLEAN".to_string(),
        review_status: "APPROVED".to_string(),
    }));

    let code = dispatch(&mut env, &argv(&["gwt", "pr", "current"]));
    assert_eq!(code, 0);
    assert_eq!(env.pr_current_call_count, 1);

    let out = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(out.contains("#77 [OPEN] Current PR"));
    assert!(out.contains("https://example.com/pr/77"));
    assert!(out.contains("merge_state: CLEAN"));
}

#[test]
fn red_108a_dispatch_pr_create_uses_live_transport() {
    let tmp = TempDir::new().unwrap();
    // Ready creation classifies the actual diff; use an empty, known baseline.
    for args in [
        vec!["init", "-q"],
        vec![
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "chore: fixture",
        ],
        vec!["update-ref", "refs/remotes/origin/develop", "HEAD"],
    ] {
        assert!(gwt_core::process::hidden_command("git")
            .args(args)
            .current_dir(tmp.path())
            .status()
            .unwrap()
            .success());
    }
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    env.files.insert(
        "/virtual/pr-body.md".to_string(),
        "## Summary\n\nBody".to_string(),
    );
    env.seed_created_pr(PrStatus {
        head_ref_name: String::new(),
        check_counts: None,
        number: 88,
        title: "Created PR".to_string(),
        state: gwt_git::pr_status::PrState::Open,
        url: "https://example.com/pr/88".to_string(),
        created_at: None,
        ci_status: "PENDING".to_string(),
        mergeable: "UNKNOWN".to_string(),
        merge_state_status: "UNKNOWN".to_string(),
        review_status: "REVIEW_REQUIRED".to_string(),
    });

    let code = dispatch(
        &mut env,
        &argv(&[
            "gwt",
            "pr",
            "create",
            "--base",
            "develop",
            "--head",
            "feature/hooks",
            "--title",
            "Created PR",
            "-f",
            "/virtual/pr-body.md",
            "--label",
            "release",
        ]),
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&env.stdout));
    assert_eq!(
        env.pr_create_call_log,
        vec![PrCreateCall {
            base: "develop".to_string(),
            head: Some("feature/hooks".to_string()),
            title: "Created PR".to_string(),
            body: "## Summary\n\nBody".to_string(),
            labels: vec!["release".to_string()],
            draft: false,
        }]
    );

    let out = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(out.contains("created pull request"));
    assert!(out.contains("#88 [OPEN] Created PR"));
}

#[test]
fn red_108b_dispatch_pr_edit_uses_live_transport() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    env.files.insert(
        "/virtual/pr-body.md".to_string(),
        "## Summary\n\nUpdated".to_string(),
    );
    env.seed_pr(
        42,
        PrStatus {
            head_ref_name: String::new(),
            check_counts: None,
            number: 42,
            title: "Updated PR".to_string(),
            state: gwt_git::pr_status::PrState::Open,
            url: "https://example.com/pr/42".to_string(),
            created_at: None,
            ci_status: "SUCCESS".to_string(),
            mergeable: "MERGEABLE".to_string(),
            merge_state_status: "CLEAN".to_string(),
            review_status: "APPROVED".to_string(),
        },
    );
    env.pr_quarantine_contexts.insert(
        42,
        serde_json::from_value(serde_json::json!({
            "number": 42,
            "body": "Original PR description",
            "comments": []
        }))
        .unwrap(),
    );

    let code = dispatch(
        &mut env,
        &argv(&[
            "gwt",
            "pr",
            "edit",
            "42",
            "--title",
            "Updated PR",
            "-f",
            "/virtual/pr-body.md",
            "--add-label",
            "release",
        ]),
    );
    assert_eq!(code, 0);
    assert_eq!(
        env.pr_edit_call_log,
        vec![PrEditCall {
            number: 42,
            base: None,
            title: Some("Updated PR".to_string()),
            body: Some("## Summary\n\nUpdated".to_string()),
            add_labels: vec!["release".to_string()],
        }]
    );

    let out = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(out.contains("updated pull request"));
    assert!(out.contains("#42 [OPEN] Updated PR"));
}

#[test]
fn red_109_dispatch_pr_view_reads_live_data() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    env.seed_pr(
        42,
        PrStatus {
            head_ref_name: String::new(),
            check_counts: None,
            number: 42,
            title: "Viewed PR".to_string(),
            state: gwt_git::pr_status::PrState::Merged,
            url: "https://example.com/pr/42".to_string(),
            created_at: None,
            ci_status: "SUCCESS".to_string(),
            mergeable: "UNKNOWN".to_string(),
            merge_state_status: "UNKNOWN".to_string(),
            review_status: "APPROVED".to_string(),
        },
    );

    let code = dispatch(&mut env, &argv(&["gwt", "pr", "view", "42"]));
    assert_eq!(code, 0);
    assert_eq!(env.pr_view_call_log, vec![42]);

    let out = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(out.contains("#42 [MERGED] Viewed PR"));
    assert!(out.contains("mergeable: UNKNOWN"));
    assert!(out.contains("merge_state: UNKNOWN"));
}

#[test]
fn red_109_dispatch_pr_current_surfaces_branch_behind_as_effective_merge_state() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    env.seed_current_pr(Some(PrStatus {
        head_ref_name: String::new(),
        check_counts: None,
        number: 91,
        title: "Update branch required".to_string(),
        state: gwt_git::pr_status::PrState::Open,
        url: "https://example.com/pr/91".to_string(),
        created_at: None,
        ci_status: "SUCCESS".to_string(),
        mergeable: "MERGEABLE".to_string(),
        merge_state_status: "BEHIND".to_string(),
        review_status: "REVIEW_REQUIRED".to_string(),
    }));

    let code = dispatch(&mut env, &argv(&["gwt", "pr", "current"]));
    assert_eq!(code, 0);

    let out = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(out.contains("mergeable: BEHIND"));
    assert!(out.contains("merge_state: BEHIND"));
}

#[test]
fn red_109a_dispatch_pr_comment_posts_live_comment() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    env.files.insert(
        "/virtual/pr-comment.md".to_string(),
        "Looks good now.".to_string(),
    );

    let code = dispatch(
        &mut env,
        &argv(&["gwt", "pr", "comment", "42", "-f", "/virtual/pr-comment.md"]),
    );
    assert_eq!(code, 0);
    assert_eq!(env.pr_comments, vec![(42, "Looks good now.".to_string())]);

    let out = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(out.contains("created comment on PR #42"));
}

#[test]
fn red_109b_dispatch_pr_reviews_reads_live_data() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    env.seed_pr_reviews(
        42,
        vec![PrReview {
            id: "1".to_string(),
            state: "CHANGES_REQUESTED".to_string(),
            body: "Please add coverage.".to_string(),
            submitted_at: "2026-04-10T00:00:00Z".to_string(),
            author: "reviewer".to_string(),
        }],
    );

    let code = dispatch(&mut env, &argv(&["gwt", "pr", "reviews", "42"]));
    assert_eq!(code, 0);
    assert_eq!(env.pr_reviews_call_log, vec![42]);

    let out = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(out.contains("=== review:1 [CHANGES_REQUESTED] by reviewer"));
    assert!(out.contains("Please add coverage."));
}

#[test]
fn red_109c_dispatch_pr_review_threads_reads_live_data() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    env.seed_pr_review_threads(
        42,
        vec![PrReviewThread {
            id: "thread-1".to_string(),
            is_resolved: false,
            is_outdated: false,
            path: "src/lib.rs".to_string(),
            line: Some(12),
            comments: vec![PrReviewThreadComment {
                id: "comment-1".to_string(),
                body: "Please rename this variable.".to_string(),
                created_at: "2026-04-10T00:00:00Z".to_string(),
                updated_at: "2026-04-10T00:00:00Z".to_string(),
                author: "reviewer".to_string(),
            }],
        }],
    );

    let code = dispatch(&mut env, &argv(&["gwt", "pr", "review-threads", "42"]));
    assert_eq!(code, 0);
    assert_eq!(env.pr_review_threads_call_log, vec![42]);

    let out = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(out.contains("=== thread:thread-1 resolved=false"));
    assert!(out.contains("Please rename this variable."));
}

#[test]
fn red_109d_dispatch_pr_reply_and_resolve_targets_unresolved_threads() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    env.files.insert(
        "/virtual/reply.md".to_string(),
        "Fixed in latest commit.".to_string(),
    );
    env.seed_pr_review_threads(
        42,
        vec![
            PrReviewThread {
                id: "thread-1".to_string(),
                is_resolved: false,
                is_outdated: false,
                path: "src/lib.rs".to_string(),
                line: Some(12),
                comments: vec![],
            },
            PrReviewThread {
                id: "thread-2".to_string(),
                is_resolved: true,
                is_outdated: false,
                path: "src/main.rs".to_string(),
                line: Some(99),
                comments: vec![],
            },
            PrReviewThread {
                id: "thread-3".to_string(),
                is_resolved: false,
                is_outdated: true,
                path: "src/old.rs".to_string(),
                line: None,
                comments: vec![],
            },
        ],
    );

    let code = dispatch(
        &mut env,
        &argv(&[
            "gwt",
            "pr",
            "review-threads",
            "reply-and-resolve",
            "42",
            "-f",
            "/virtual/reply.md",
        ]),
    );
    assert_eq!(code, 0);
    assert_eq!(
        env.pr_reply_and_resolve_call_log,
        vec![(42, "Fixed in latest commit.".to_string(), None)]
    );

    let out = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(out.contains("replied to and resolved 2 review threads on PR #42"));
}

#[test]
fn red_110_dispatch_pr_checks_renders_summary_and_checks() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    env.seed_pr_checks(
        42,
        PrChecksSummary {
            summary: "PR #42 | CI: FAILURE | Merge: BEHIND | Review: CHANGES_REQUESTED".to_string(),
            ci_status: "FAILURE".to_string(),
            merge_status: "BEHIND".to_string(),
            review_status: "CHANGES_REQUESTED".to_string(),
            check_counts: None,
            required_pending_count: None,
            checks: vec![PrCheckItem {
                name: "test".to_string(),
                state: "COMPLETED".to_string(),
                conclusion: "FAILURE".to_string(),
                url: "https://example.com/runs/1".to_string(),
                started_at: "2026-04-10T00:00:00Z".to_string(),
                completed_at: "2026-04-10T00:01:00Z".to_string(),
                workflow: "CI".to_string(),
                is_required: None,
            }],
        },
    );

    let code = dispatch(&mut env, &argv(&["gwt", "pr", "checks", "42"]));
    assert_eq!(code, 0);
    assert_eq!(env.pr_checks_call_log, vec![42]);

    let out = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(out.contains("summary: PR #42 | CI: FAILURE"));
    assert!(out.contains("merge: BEHIND"));
    assert!(out.contains("- test [COMPLETED / FAILURE]"));
    assert!(out.contains("workflow: CI"));
}

#[test]
fn red_111_dispatch_actions_logs_is_live_first() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    env.seed_run_log(101, "first run log");

    let code = dispatch(&mut env, &argv(&["gwt", "actions", "logs", "--run", "101"]));
    assert_eq!(code, 0);
    assert_eq!(env.run_log_call_log, vec![101]);
    let first = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(first.contains("first run log"));

    env.stdout.clear();
    env.seed_run_log(101, "fresh run log");
    let code = dispatch(&mut env, &argv(&["gwt", "actions", "logs", "--run", "101"]));
    assert_eq!(code, 0);
    assert_eq!(env.run_log_call_log, vec![101, 101]);
    let second = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(second.contains("fresh run log"));
}

#[test]
fn red_112_dispatch_actions_job_logs_is_live_first() {
    let tmp = TempDir::new().unwrap();
    let mut env = TestEnv::new(tmp.path().to_path_buf());
    env.seed_job_log(202, "first job log");

    let code = dispatch(
        &mut env,
        &argv(&["gwt", "actions", "job-logs", "--job", "202"]),
    );
    assert_eq!(code, 0);
    assert_eq!(env.job_log_call_log, vec![202]);
    let first = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(first.contains("first job log"));

    env.stdout.clear();
    env.seed_job_log(202, "fresh job log");
    let code = dispatch(
        &mut env,
        &argv(&["gwt", "actions", "job-logs", "--job", "202"]),
    );
    assert_eq!(code, 0);
    assert_eq!(env.job_log_call_log, vec![202, 202]);
    let second = String::from_utf8(env.stdout.clone()).unwrap();
    assert!(second.contains("fresh job log"));
}
