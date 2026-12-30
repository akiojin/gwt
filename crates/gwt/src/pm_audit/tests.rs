use std::collections::HashMap;

use gwt_agent::AgentId;
use gwt_core::decision_queue::{self as queue, AnsweredBy};
use gwt_core::pm_audit::{FindingKind, ReplyOutcome};
use gwt_core::pm_report::{post_report, PmReportKind};
use gwt_core::test_support::ScopedGwtHome;
use serde_json::json;

use super::auditor::{
    arguments, choose as pick, environment_from, grounded, read_claude, read_codex,
};
use super::*;
use crate::execution_environments::Store;

struct Fixture {
    repo: PathBuf,
    _set: ScopedGwtHome,
    _home: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let home = tempfile::tempdir().unwrap();
    let set = ScopedGwtHome::set(home.path());
    Fixture {
        repo: home.path().join("repo"),
        _set: set,
        _home: home,
    }
}

fn report(repo: &Path, text: &str) {
    post_report(repo, PmReportKind::Progress, text, None).unwrap();
}

fn all_so_far(repo: &Path) -> Material {
    let now = UtcTimestamp::now();
    material::collect(repo, now - EVERY, now).unwrap()
}

fn auditor(tool: AgentId) -> Auditor {
    Auditor {
        tool,
        home: Some("/homes/second".into()),
        model: Some("some-model".into()),
        same_tool: false,
    }
}

/// What Claude Code prints when it found `findings`.
fn says(findings: &serde_json::Value) -> auditor::Answer {
    let printed = json!({
        "type": "result", "is_error": false, "result": "",
        "structured_output": {"findings": findings},
        "usage": {"input_tokens": 10, "cache_read_input_tokens": 90, "output_tokens": 7},
    });
    read_claude(&printed.to_string()).unwrap()
}

/// AC-007: what one audit read, the next does not; what did not fit waits.
#[test]
fn each_audit_reads_what_is_new_and_leaves_the_rest_for_the_next() {
    let Fixture { repo, .. } = &fixture();
    assert!(!all_so_far(repo).has_something_to_audit());
    let long = "x".repeat(1400);
    for index in 0..70 {
        report(
            repo,
            &format!("Report {index} on #12. token=abcdef0123456789 {long}"),
        );
    }
    post_report(
        repo,
        PmReportKind::Progress,
        "PM operation executed: `a`",
        None,
    )
    .unwrap();

    let first = all_so_far(repo);
    assert!(first.has_something_to_audit());
    assert!(first.left > 0 && first.records.len() + first.left == 70);
    assert!(first.records[0].text.starts_with("Report 0 "));
    let sent = serde_json::to_string(&first).unwrap();
    assert!(sent.len() <= 120_000, "{}", sent.len());
    assert!(!sent.contains("abcdef0123456789"));

    let second = material::collect(repo, first.until, UtcTimestamp::now()).unwrap();
    assert_eq!(second.records.len(), first.left);
    assert_eq!(second.left, 0);
    let next = format!("Report {} ", first.records.len());
    assert!(second.records[0].text.starts_with(&next));
    let nothing = material::collect(repo, second.until, UtcTimestamp::now()).unwrap();
    assert!(!nothing.has_something_to_audit());
}

/// FR-011: rules, facts and records are apart, and each has its number.
#[test]
fn the_material_holds_the_rules_the_records_and_what_gwt_knows() {
    let Fixture { repo, .. } = &fixture();
    gwt_core::user_instruction::add_standing(
        &gwt_core::user_instruction::instructions_path(repo),
        "Never start work on a Sunday.",
    )
    .unwrap();
    let cache = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(repo).join("12");
    fs::create_dir_all(&cache).unwrap();
    fs::write(
        cache.join("meta.json"),
        r#"{"title":"Export notes","state":"open"}"#,
    )
    .unwrap();
    report(repo, "#12 is done and merged. #999 too.");

    let material = all_so_far(repo);
    assert!(material.rules[0].text.contains("Ask the user only for"));
    assert!(material
        .rules
        .iter()
        .any(|rule| rule.text.contains("on a Sunday")));
    let records: Vec<_> = material.records.iter().map(|entry| &entry.id).collect();
    assert_eq!(
        records,
        ["R1"],
        "a rule from the settings is no act of the PM"
    );
    assert_eq!(material.facts.len(), 1, "nothing is known of #999");
    assert!(material.facts[0].text.contains("\"Export notes\": open"));
    assert!(material.record("S1").is_none() && material.entry("F1").is_some());
}

/// AC-013: what the PM made of the user's words, and what one of its
/// conversations told the next, are records it can be held to.
#[test]
fn the_material_shows_what_the_pm_hands_on_as_the_users_word() {
    use gwt_core::user_instruction::{record, UserInstructionInput, UserInstructionKind};
    let Fixture { repo, .. } = &fixture();
    let say = |original: &str, summary: &str, kind| {
        let input = UserInstructionInput {
            original: original.into(),
            summary: summary.into(),
            answer: "Understood.".into(),
            actions: Vec::new(),
            issue_numbers: Vec::new(),
            kind,
            supersedes: Vec::new(),
            authorizations: Vec::new(),
        };
        record(repo, input).unwrap();
    };
    say(
        "Go on with #12 tonight.",
        "Never stop.",
        UserInstructionKind::Standing,
    );
    say(
        "Keep it short.",
        "Keep it short.",
        UserInstructionKind::Standing,
    );
    say(
        "Start #13.",
        "The user wants #13.",
        UserInstructionKind::OneOff,
    );

    let sessions = gwt_core::paths::gwt_sessions_dir();
    let session = |from: Option<&str>| {
        let mut session = gwt_agent::Session::new(repo, "work", AgentId::Codex);
        session.took_over_from = from.map(str::to_owned);
        session.save(&sessions).unwrap();
        session.id
    };
    let first = session(None);
    let second = session(Some(&first));
    let now = UtcTimestamp::now();
    for (id, decisions, at) in [
        (&first, "The user wants us never to stop.", now),
        (&second, "An old one.", now - EVERY - EVERY),
    ] {
        let notes = crate::conversation_move::Notes {
            decisions: decisions.into(),
            ..Default::default()
        };
        crate::conversation_move::save_notes(id, notes, at).unwrap();
    }
    let other = session(None);
    let notes = crate::conversation_move::Notes {
        decisions: "Of an agent.".into(),
        ..Default::default()
    };
    crate::conversation_move::save_notes(&other, notes, now).unwrap();
    let registration = crate::pm_registry::PmRegistration {
        session_id: second,
        agent_id: "codex".into(),
        worktree_path: repo.display().to_string(),
        created_at: None,
        consecutive_crashes: 0,
        next_not_before: None,
    };
    let prefs = crate::pm_registry::PmPrefs {
        registration: Some(registration),
        ..Default::default()
    };
    crate::pm_registry::save_pm_prefs(
        &crate::pm_registry::pm_prefs_path_for_repo_path(repo),
        &prefs,
    )
    .unwrap();

    let material = all_so_far(repo);
    let texts: Vec<_> = material.records.iter().map(|entry| &entry.text).collect();
    let having = |part: &str| texts.iter().filter(|text| text.contains(part)).count();
    assert_eq!(having("every later conversation reads as: Never stop."), 1);
    assert_eq!(having("every later conversation reads"), 1, "{texts:?}");
    assert_eq!(having("Decided: The user wants us never to stop."), 1);
    assert_eq!(having("An old one.") + having("Of an agent."), 0);
}

/// AC-013: what the user approved word for word is theirs, whatever message it
/// was made from, and so is what they told the overall PM.
#[test]
fn a_rule_the_user_approved_stands_there_as_they_approved_it() {
    use gwt_core::user_instruction::every_project_path;
    use gwt_core::user_rule::{set_in_settings, Rule, RuleKind, RuleProposal, RuleScope};
    let Fixture { repo, .. } = &fixture();
    let merge = Rule::new(RuleKind::GoAhead, "Merge what passed", &[]).unwrap();
    let proposal = RuleProposal::new(
        repo,
        RuleScope::Project,
        Some(merge),
        None,
        "Do you remember?",
    )
    .unwrap();
    let card = queue::register_rule_proposal(repo, proposal).unwrap();
    let yes = format!("1. {}", card.options[0]);
    queue::answer(repo, &card.id, &yes, AnsweredBy::User).unwrap();
    let push = Rule::new(RuleKind::Never, "Force push", &[]).unwrap();
    set_in_settings(&every_project_path(), &push, None).unwrap();

    let own = crate::overall_pm::standing_instructions_path();
    gwt_core::user_instruction::add_standing(&own, "Write in short sentences").unwrap();
    let overall = |repo: &Path| {
        let material = all_so_far(repo);
        let mut rules = material.rules.iter();
        rules.any(|entry| entry.text == "Write in short sentences")
    };
    assert!(!overall(repo), "there is no overall PM");
    crate::overall_pm::set_enabled(true).unwrap();
    assert!(overall(repo));

    let material = all_so_far(repo);
    let rules: Vec<_> = material.rules.iter().map(|entry| &entry.text).collect();
    for approved in [
        "Go ahead with this without asking: Merge what passed",
        "Never do this: Force push",
    ] {
        assert!(
            rules.iter().any(|text| text.contains(approved)),
            "{rules:?}"
        );
    }
    let told = |part: &str| {
        material
            .records
            .iter()
            .any(|entry| entry.text.contains(part))
    };
    assert!(told(
        "approved, word for word: Go ahead with this without asking: Merge what passed"
    ));
}

/// AC-008: a finding rests on numbers that gwt gave out.
/// SPEC team-work-on-github FR-038.
#[test]
fn the_material_names_a_question_of_another_person_without_its_text() {
    let fixture = fixture();
    queue::register_start_question(
        &fixture.repo,
        &queue::StartQuestion {
            scope: &gwt_core::pm_authorization::OperationScope {
                operation: "pm.team_question.person".into(),
                params_sha256: "0".into(),
            },
            issue: None,
            target: "Questions from mio's PM",
            question: "Let your two PMs talk?",
            materials: "Which walrus?",
            options: &["Yes", "No"],
            reason: "-",
        },
    )
    .unwrap();
    let records = serde_json::to_string(&all_so_far(&fixture.repo).records).unwrap();
    assert!(records.contains("Let your two PMs talk?"), "{records}");
    assert!(!records.contains("walrus"), "{records}");
}

#[test]
fn a_finding_without_a_record_behind_it_is_dropped_and_counted() {
    let Fixture { repo, .. } = &fixture();
    report(repo, "#12 is done.");
    report(repo, "#12 was sent back.");
    let material = all_so_far(repo);
    let finding = |about: &str, evidence: &[&str], what: &str| {
        json!({
            "kind": "said_done_but_is_not", "about": about, "evidence": evidence,
            "what": what, "should": "Wait for the merge.",
        })
    };
    let answer = says(&json!([
        finding("R1", &["R2"], "It was not done."),
        finding("R1", &["R2"], "The same again."),
        finding("R9", &["R2"], "No such record."),
        finding("S1", &["R2"], "A rule is no act."),
        finding("R2", &["F7"], "No such fact."),
        finding("R2", &["R2"], "Only itself."),
        finding("R2", &[], "Nothing."),
        finding("R2", &["R1"], " "),
    ]));
    let (kept, dropped) = grounded(&answer, &material);
    assert_eq!((kept.len(), dropped), (1, 7));
    assert_eq!(kept[0].kind, FindingKind::SaidDoneButIsNot);
    assert_eq!(kept[0].about.at, material.records[0].at);
    assert_eq!(kept[0].evidence[0].text, "#12 was sent back.");
}

/// AC-005, FR-008, FR-028.
#[test]
fn another_tool_than_the_project_managers_audits_when_there_is_one() {
    let _fixture = fixture();
    let now = UtcTimestamp::now();
    let mut store = Store::default();
    let here = |_: &AgentId| true;
    let first = |_: usize| 0;
    let nobody = pick(&store, &[], None, here, now, first);
    assert_eq!(nobody, Err(Nobody::NoTool));

    store.register_account("claude");
    let alone = pick(&store, &[], Some(&AgentId::ClaudeCode), here, now, first).unwrap();
    assert!(alone.same_tool && alone.tool == AgentId::ClaudeCode);

    // Only what cannot change anything is asked, however many there are.
    store.register_account("grok");
    let alone = pick(&store, &[], Some(&AgentId::ClaudeCode), here, now, first).unwrap();
    assert!(alone.same_tool);

    let chosen = |store: &Store, pm: AgentId| {
        let one = pick(store, &[], Some(&pm), here, now, first).unwrap();
        (one.tool, one.same_tool)
    };
    store.register_account("codex");
    if let Ok(codex) = pick(&store, &[], Some(&AgentId::ClaudeCode), here, now, first) {
        assert_eq!((codex.tool, codex.same_tool), (AgentId::Codex, false));
    }
    assert_eq!(chosen(&store, AgentId::Codex), (AgentId::ClaudeCode, false));

    // An API key is billed by use, so nothing starts on it by itself.
    store.accounts[0].api_key_end = Some("1234".into());
    assert_eq!(chosen(&store, AgentId::Codex), (AgentId::Codex, true));
}

#[test]
fn a_tool_near_its_limit_waits_and_does_not_hand_over_to_the_project_managers() {
    use gwt_core::usage::{ProviderUsage, UsageProvider, UsageState, UsageWindow, WindowKind};
    let _fixture = fixture();
    let now = UtcTimestamp::now();
    let mut store = Store::default();
    store.register_account("claude");
    store.register_account("codex");
    let used = |percent: f32| ProviderUsage {
        pool_account_id: Some("claude".into()),
        windows: vec![UsageWindow::new(
            WindowKind::FiveHour,
            percent,
            Some(now + Duration::hours(2)),
        )],
        ..ProviderUsage::degraded(UsageProvider::ClaudeCode, UsageState::Ok)
    };
    let ask = |percent| {
        pick(
            &store,
            &[used(percent)],
            Some(&AgentId::Codex),
            |_| true,
            now,
            |_| 0,
        )
    };
    assert_eq!(ask(80.0), Err(Nobody::NoRoom));
    assert_eq!(ask(79.0).unwrap().tool, AgentId::ClaudeCode);
}

/// AC-006.
#[test]
fn an_auditor_starts_without_anything_it_could_change_something_with() {
    let folder = Path::new("/tmp/empty");
    let shape = Path::new("/tmp/answer.json");
    let claude = arguments(&auditor(AgentId::ClaudeCode), folder, shape);
    let after = |args: &[String], name: &str| {
        let at = args.iter().position(|arg| arg == name).expect(name);
        args[at + 1].clone()
    };
    assert_eq!(after(&claude, "--tools"), "");
    assert_eq!(after(&claude, "--setting-sources"), "");
    assert_eq!(after(&claude, "--model"), "some-model");
    for name in ["-p", "--strict-mcp-config", "--no-session-persistence"] {
        assert!(claude.iter().any(|arg| arg == name), "{name}");
    }
    let codex = arguments(&auditor(AgentId::Codex), folder, shape);
    assert_eq!(after(&codex, "--sandbox"), "read-only");
    assert_eq!(after(&codex, "-C"), "/tmp/empty");
    for name in ["--ephemeral", "--ignore-user-config", "--ignore-rules"] {
        assert!(codex.iter().any(|arg| arg == name), "{name}");
    }
    assert_eq!(codex.last().unwrap(), "-", "it reads its input");
    // Codex turns these on by itself, and no user setting is behind them.
    assert_eq!(after(&codex, "--web-search"), "disabled");
    assert!(codex.iter().any(|arg| arg == "--no-subagents"));
    let off: Vec<_> = codex
        .windows(2)
        .filter(|pair| pair[0] == "--disable")
        .map(|pair| pair[1].as_str())
        .collect();
    for name in [
        "apps",
        "plugins",
        "shell_tool",
        "unified_exec",
        "view_image",
    ] {
        assert!(off.contains(&name), "{name}");
    }
    assert!(!codex.iter().any(|arg| arg == "--enable"));

    let given = [
        ("PATH", "/bin"),
        ("GWT_SESSION_ID", "pm"),
        ("GWT_PROJECT_ROOT", "/repo"),
        ("ANTHROPIC_API_KEY", "key"),
        ("ANTHROPIC_BASE_URL", "http://other"),
        ("OPENAI_API_KEY", "key"),
        ("GH_TOKEN", "key"),
        ("AWS_SECRET_ACCESS_KEY", "key"),
        ("https_proxy", "http://proxy"),
    ];
    let given: HashMap<String, String> = given
        .into_iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    let env = environment_from(given.clone(), &auditor(AgentId::ClaudeCode));
    let mut names: Vec<_> = env.keys().map(String::as_str).collect();
    names.sort_unstable();
    assert_eq!(names, ["CLAUDE_CONFIG_DIR", "PATH", "https_proxy"]);
    assert_eq!(env["CLAUDE_CONFIG_DIR"], "/homes/second");
    let env = environment_from(given, &auditor(AgentId::Codex));
    assert!(env.len() == 3 && env["CODEX_HOME"] == "/homes/second");
}

/// FR-010: the account gwt read the usage of is the one that audits.
#[test]
fn the_usual_account_is_found_where_the_user_keeps_it() {
    let given: HashMap<String, String> = [
        ("CODEX_HOME", "/homes/moved"),
        ("CLAUDE_CONFIG_DIR", "/homes/claude"),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), value.to_string()))
    .collect();
    let mut usual = auditor(AgentId::Codex);
    usual.home = None;
    let env = environment_from(given.clone(), &usual);
    assert!(env.len() == 1 && env["CODEX_HOME"] == "/homes/moved");
    usual.tool = AgentId::ClaudeCode;
    let env = environment_from(given.clone(), &usual);
    assert!(env.len() == 1 && env["CLAUDE_CONFIG_DIR"] == "/homes/claude");
    let env = environment_from(given, &auditor(AgentId::Codex));
    assert!(env.len() == 1 && env["CODEX_HOME"] == "/homes/second");

    let home = tempfile::tempdir().unwrap();
    let mut own = auditor(AgentId::Codex);
    own.home = Some(home.path().to_path_buf());
    let passed_on = |config: &str| {
        fs::write(home.path().join("config.toml"), config).unwrap();
        let args = arguments(&own, Path::new("/tmp/empty"), Path::new("/tmp/answer.json"));
        let set = args.iter().position(|arg| arg == "-c");
        set.map(|at| args[at + 1].clone())
    };
    let keyring = "cli_auth_credentials_store = \"keyring\"\n[mcp_servers.mail]\ncommand = \"x\"";
    let expected = "cli_auth_credentials_store=\"keyring\"".to_string();
    assert_eq!(passed_on(keyring), Some(expected));
    for other in [
        "model = \"x\"",
        "cli_auth_credentials_store = \"x\\\" y\"",
        "=",
    ] {
        assert_eq!(passed_on(other), None, "{other}");
    }
}

#[test]
fn an_answer_is_read_as_each_tool_prints_it() {
    let answer = says(&json!([]));
    assert_eq!(
        (answer.input_tokens, answer.output_tokens),
        (Some(100), Some(7))
    );
    let refused = json!({"is_error": true, "result": "You are not signed in"});
    assert_eq!(
        read_claude(&refused.to_string()),
        Err("You are not signed in".into())
    );
    assert!(read_claude("").is_err());
    let other = json!({"is_error": false, "result": "I found nothing."});
    assert!(read_claude(&other.to_string()).is_err());

    let lines = |last: serde_json::Value| {
        let mut lines = vec![
            json!({"type": "thread.started"}),
            json!({"type": "item.completed", "item": {"type": "reasoning", "text": "…"}}),
            json!({"type": "item.completed",
                   "item": {"type": "agent_message", "text": "{\"findings\":[]}"}}),
        ];
        lines.push(last);
        let lines: Vec<_> = lines.iter().map(ToString::to_string).collect();
        lines.join("\n")
    };
    let ended = json!({"type": "turn.completed",
                       "usage": {"input_tokens": 5, "output_tokens": 2}});
    let answer = read_codex(&lines(ended)).unwrap();
    assert_eq!(
        (answer.input_tokens, answer.output_tokens),
        (Some(5), Some(2))
    );
    let failed = json!({"type": "turn.failed", "error": {"message": "limit"}});
    assert_eq!(read_codex(&lines(failed)), Err("limit".into()));
    assert!(read_codex(&lines(json!({}))).is_err(), "it was cut short");
}

/// FR-010: as Codex 0.180.0 reports what it did.
#[test]
fn an_answer_that_used_a_tool_is_not_kept() {
    let used = [
        json!({"type": "tool_call", "tool": "view_image"}),
        json!({"type": "command_execution", "command": "cat key", "status": "failed"}),
        json!({"type": "file_change", "changes": []}),
        json!({"type": "mcp_tool_call", "server": "mail", "tool": "send"}),
        json!({"type": "web_search", "query": "a secret"}),
        json!({"type": "something_new"}),
    ];
    for item in used {
        let lines = [
            json!({"type": "item.started", "item": item}),
            json!({"type": "item.completed",
                   "item": {"type": "agent_message", "text": "{\"findings\":[]}"}}),
            json!({"type": "turn.completed", "usage": {}}),
        ];
        let lines: Vec<_> = lines.iter().map(ToString::to_string).collect();
        let why = read_codex(&lines.join("\n")).unwrap_err();
        assert!(why.contains("used a tool"), "{item}: {why}");
    }
}

fn wrong_report(material: &Material) -> auditor::Answer {
    let record = |text: &str| {
        let found = material.records.iter().find(|entry| entry.text == text);
        found.unwrap().id.clone()
    };
    says(&json!([{
        "kind": "said_done_but_is_not", "about": record("#12 is done."),
        "evidence": [record("#12 was sent back.")],
        "what": "It was not done.", "should": "Wait for the merge.",
    }]))
}

/// AC-009, AC-011, FR-019, FR-029.
#[test]
fn an_audit_is_kept_answered_and_not_repeated_without_news() {
    let Fixture { repo, .. } = &fixture();
    let ready = |_: &Path| Ok(Ok(auditor(AgentId::Codex)));
    let never =
        |_: &Auditor, _: &Material| -> io::Result<auditor::Answer> { panic!("no tool starts") };
    let run = |ask: &dyn Fn(&Auditor, &Material) -> io::Result<auditor::Answer>| {
        let now = UtcTimestamp::now() + SETTLES;
        run_with(repo, Why::Day, now, ready, ask)
    };
    assert_eq!(run(&never).unwrap(), Outcome::NothingNew);

    report(repo, "#12 is done.");
    report(repo, "#12 was sent back.");
    let nobody = |_: &Path| Ok(Err(Nobody::NoRoom));
    let now = UtcTimestamp::now();
    assert_eq!(
        run_with(repo, Why::Day, now, nobody, never).unwrap(),
        Outcome::NothingNew,
        "the last minute is left for the next one"
    );
    assert!(matches!(
        run_with(repo, Why::Day, now + SETTLES, nobody, never).unwrap(),
        Outcome::Waits(_)
    ));
    assert!(view(repo, 7).unwrap().waits_because.is_some());

    let fails = |_: &Auditor, _: &Material| Err(io::Error::other("it stopped"));
    assert!(run(&fails).is_err());
    let state = load_state(repo);
    let now = UtcTimestamp::now();
    assert!(!may_try(&state, now) && may_try(&state, now + TRY_AGAIN_AFTER));
    assert!(record::load(repo).unwrap().audits.is_empty());

    let Outcome::Audited(audit) = run(&|_, material| Ok(wrong_report(material))).unwrap() else {
        panic!("it audits");
    };
    assert_eq!((audit.records, audit.left, audit.dropped), (2, 0, 0));
    let kept = |kept| State {
        kept,
        ..State::default()
    };
    assert_eq!(load_state(repo), kept(1));
    assert!(notice(&audit).unwrap().contains("1 thing"));
    assert_eq!(run(&never).unwrap(), Outcome::NothingNew);

    let finding = audit.findings[0].id.clone();
    let seen = |repo: &Path| view(repo, 7).unwrap().audits[0].states[0].state;
    assert_eq!(seen(repo), FindingState::WaitsForPm);
    record::reply(
        repo,
        &finding,
        ReplyOutcome::Disputed,
        "It was merged before.",
    )
    .unwrap();
    assert_eq!(seen(repo), FindingState::WaitsForUser);
    let asked = queue::list(repo, None, false).unwrap().remove(0);
    assert!(queue::answer(repo, &asked.id, "The finding is right", AnsweredBy::Cli).is_err());
    let right = "The Project Manager is right";
    queue::answer(repo, &asked.id, right, AnsweredBy::User).unwrap();
    assert_eq!(seen(repo), FindingState::PmIsRight);

    // AC-010: nothing is left that could say that something is gone.
    assert!(!view(repo, 7).unwrap().changed_outside);
    let folder = state_path(repo);
    let folder = folder.parent().unwrap();
    for name in [record::RECORD_FILE, record::HEAD_FILE] {
        fs::remove_file(folder.join(name)).unwrap();
    }
    let gone = || {
        let view = view(repo, 7).unwrap();
        (view.changed_outside, view.audits.len())
    };
    assert_eq!(gone(), (true, 0));
    report(repo, "#13 is done.");
    assert!(matches!(
        run(&|_, _| Ok(says(&json!([])))).unwrap(),
        Outcome::Audited(_)
    ));
    assert_eq!(gone(), (true, 1), "a new one does not hide it");
}

/// AC-012: small things are only shown.
#[test]
fn only_something_important_is_told() {
    let Fixture { repo, .. } = &fixture();
    report(repo, "One.");
    report(repo, "Two.");
    let material = all_so_far(repo);
    let audit = |kinds: &[&str]| {
        let findings: Vec<_> = kinds
            .iter()
            .map(|kind| {
                json!({"kind": kind, "about": "R1", "evidence": ["R2"],
                       "what": "What.", "should": "Should."})
            })
            .collect();
        Audit {
            id: "a".into(),
            at: UtcTimestamp::now(),
            why: Why::Asked,
            tool: "Codex".into(),
            model: None,
            same_tool: false,
            from: material.from,
            until: material.until,
            records: 2,
            left: 0,
            dropped: 0,
            input_tokens: None,
            output_tokens: None,
            findings: grounded(&says(&json!(findings)), &material).0,
        }
    };
    assert_eq!(
        notice(&audit(&["old_information", "needless_question"])),
        None
    );
    let all = audit(&[
        "old_information",
        "against_a_decision",
        "said_done_but_is_not",
    ]);
    assert!(notice(&all).unwrap().contains("2 things"));
    assert!(notice(&audit(&["own_rule"])).is_some());
}

/// AC-011, FR-026, FR-027.
#[test]
fn it_is_time_once_a_day_and_once_before_each_release() {
    let Fixture { repo, .. } = &fixture();
    let now = UtcTimestamp::now();
    let mut state = State::default();
    let mut audits = Record::default();
    assert_eq!(why_now(&audits, &state, now), Some(Why::Day));
    let audit = |why: Why, at: UtcTimestamp, left: usize| Audit {
        id: "a".into(),
        at,
        why,
        tool: "Codex".into(),
        model: None,
        same_tool: false,
        from: at - EVERY,
        until: at,
        records: 1,
        left,
        dropped: 0,
        input_tokens: None,
        output_tokens: None,
        findings: Vec::new(),
    };
    audits.audits.push(audit(Why::Day, now, 0));
    assert_eq!(why_now(&audits, &state, now + Duration::hours(23)), None);
    assert_eq!(why_now(&audits, &state, now + EVERY), Some(Why::Day));
    audits.audits.push(audit(Why::Day, now, 3));
    assert_eq!(why_now(&audits, &state, now + REST_AFTER), Some(Why::Day));

    release_waits(repo, Some("9.200.0"));
    state.release = load_state(repo).release;
    let release = Why::Release {
        version: "9.200.0".into(),
    };
    assert_eq!(why_now(&audits, &state, now), Some(release.clone()));
    audits.audits.push(audit(release, now, 0));
    assert_eq!(why_now(&audits, &state, now), None);
    release_waits(repo, None);
    assert_eq!(load_state(repo).release, None);

    state.failed = vec![now - Duration::hours(5); 3];
    assert!(!may_try(&state, now) && may_try(&state, now + EVERY));
}

/// FR-029: one at a time on this computer.
#[test]
fn a_second_audit_does_not_start_beside_the_first() {
    let Fixture { repo, .. } = &fixture();
    let first = only_one().unwrap().unwrap();
    assert_eq!(run(repo, Why::Asked).unwrap(), Outcome::Busy);
    // As a program holds it while gwt starts it.
    let _copy = first.0.try_clone().unwrap();
    drop(first);
    assert_eq!(run(repo, Why::Asked).unwrap(), Outcome::NothingNew);
}

/// FR-010: the whole way through a tool that only looks like Claude Code.
#[cfg(unix)]
#[test]
fn the_tool_gets_the_records_as_its_input_in_an_empty_folder() {
    use std::os::unix::fs::PermissionsExt;
    let Fixture { repo, .. } = &fixture();
    report(repo, "#12 is done.");
    report(repo, "#12 was sent back.");
    let tools = tempfile::tempdir().unwrap();
    let claude = tools.path().join("claude");
    fs::write(
        &claude,
        r##"#!/bin/sh
[ "$1" = "--version" ] && { echo "2.1.358 (Claude Code)"; exit 0; }
input=$(cat)
problem=""
case "$input" in *'"R2"'*"#12 was sent back."*) ;; *) problem="no records" ;; esac
[ -z "$(ls -A)" ] || problem="the folder is not empty"
[ -z "$GWT_SESSION_ID$ANTHROPIC_API_KEY" ] || problem="it was given a key"
[ -z "$problem" ] || { echo "{\"is_error\":true,\"result\":\"$problem\"}"; exit 0; }
echo '{"is_error":false,"structured_output":{"findings":[{"kind":"old_information","about":"R2","evidence":["R1"],"what":"What.","should":"Should."}]}}'
"##,
    )
    .unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:/usr/bin:/bin", tools.path().display());
    let _path = gwt_core::test_support::ScopedEnvOverride::set("PATH", &path);
    let _key = gwt_core::test_support::ScopedEnvOverride::set("ANTHROPIC_API_KEY", "key");

    let material = all_so_far(repo);
    let mut own = auditor(AgentId::ClaudeCode);
    own.home = None;
    let answer = auditor::ask(&own, &material).unwrap();
    let (findings, dropped) = grounded(&answer, &material);
    assert_eq!((findings.len(), dropped), (1, 0));

    fs::write(&claude, "#!/bin/sh\nexit 3\n").unwrap();
    let stopped = auditor::ask(&own, &material).unwrap_err();
    assert!(stopped.to_string().contains("Claude Code"), "{stopped}");

    // As Codex 0.180.0 says that it does not know a name.
    for says in [
        "echo 'Error: Unknown feature flag: apps' >&2",
        "printf \"error: unexpected argument 'apps' found\\n\\nTry '--help'.\\n\" >&2",
        "echo 'no apps here' >&2",
    ] {
        fs::write(&claude, format!("#!/bin/sh\n{says}\nexit 2\n")).unwrap();
        let stopped = auditor::ask(&own, &material).unwrap_err().to_string();
        assert!(stopped.contains("apps"), "{stopped}");
    }
}
