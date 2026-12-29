use super::*;
use std::collections::HashMap;

type Answer = Result<(i32, &'static str), io::ErrorKind>;

/// A machine that answers each command line from `answers`; a command nobody
/// expected is an error of its own.
fn machine(answers: &[(&str, Answer)]) -> Arc<Probe> {
    let answers: HashMap<String, Answer> = answers
        .iter()
        .map(|(line, answer)| ((*line).to_owned(), *answer))
        .collect();
    Arc::new(move |program: &str, args: &[&str]| {
        let line = format!("{program} {}", args.join(" "));
        match answers.get(&line) {
            Some(Ok((code, stdout))) => Ok(SpawnOutput {
                exit_code: Some(*code),
                stdout: (*stdout).to_owned(),
                stderr: String::new(),
                stdout_lines: 0,
                stderr_lines: 0,
            }),
            Some(Err(kind)) => Err(io::Error::from(*kind)),
            None => Err(io::Error::other(format!("unexpected command: {line}"))),
        }
    })
}

/// What gwt knows without asking a tool.
#[derive(Default)]
struct Saved {
    installed: Vec<&'static str>,
    signed_in: Vec<&'static str>,
    /// `(tool, id, name, signed in)`.
    added: Vec<(&'static str, &'static str, &'static str, bool)>,
    python_missing: Option<Vec<String>>,
}

impl Known for Saved {
    fn installed(&self, tool: &str) -> bool {
        self.installed.contains(&tool)
    }
    fn sign_in(&self, tool: &str) -> Option<SignIn> {
        self.signed_in.contains(&tool).then(|| SignIn {
            identity: Some("octo".into()),
        })
    }
    fn accounts(&self, tool: &str) -> Vec<KnownAccount> {
        self.added
            .iter()
            .filter(|added| added.0 == tool)
            .map(|added| KnownAccount {
                id: added.1.to_owned(),
                own: added.1 == tool,
                signed_in: added.3,
                email: added.2.contains('@').then(|| added.2.to_owned()),
                given_name: added.2.strip_prefix("given ").map(str::to_owned),
                name: added.2.to_owned(),
            })
            .collect()
    }
    fn python_missing(&self) -> Option<Vec<String>> {
        self.python_missing.clone()
    }
}

const SIGNED_IN: &str =
    "HTTP/2.0 200 OK\r\nX-Oauth-Scopes: gist, repo, workflow\r\n\r\n{\"login\":\"octo\"}";
const GH_TOKEN: &str = "gh auth token --hostname github.com";
const GH_USER: &str = "gh api --hostname github.com -i user";

fn ready_machine() -> Vec<(&'static str, Answer)> {
    vec![
        ("claude --version", Ok((0, "2.0.0"))),
        (
            "claude auth status --json",
            Ok((0, r#"{"loggedIn":true,"email":"me@example.com"}"#)),
        ),
        ("codex --version", Ok((0, "codex-cli 1.0.0"))),
        ("codex login status", Ok((0, "Logged in using ChatGPT"))),
        (GH_TOKEN, Ok((0, "token\n"))),
        (GH_USER, Ok((0, SIGNED_IN))),
        ("git --version", Ok((0, "git version 2.50.0"))),
        ("git config --global --get user.name", Ok((0, "Me\n"))),
        (
            "git config --global --get user.email",
            Ok((0, "me@example.com\n")),
        ),
        ("node --version", Ok((0, "v24.0.0"))),
        ("docker --version", Ok((0, "Docker version 29.0.0"))),
    ]
}

// settings-and-profiles FR-032: some tools and projects need these two, and a
// machine without them starts all the same.
#[test]
fn node_and_docker_are_named_and_hold_nothing_back() {
    let missing = Err(io::ErrorKind::NotFound);
    let checks = with(&[
        ("node --version", missing),
        ("docker --version", Err(io::ErrorKind::TimedOut)),
    ]);
    let not_installed = (CheckState::Missing, Some(CheckReason::NotInstalled));
    assert_eq!(result(&checks, "node"), not_installed);
    let timed_out = (CheckState::Unknown, Some(CheckReason::TimedOut));
    assert_eq!(result(&checks, "docker"), timed_out);
    assert!(can_continue(&checks, true));
}

fn with(changes: &[(&'static str, Answer)]) -> Vec<SetupCheck> {
    let mut answers = ready_machine();
    for (line, answer) in changes {
        answers.retain(|(known, _)| known != line);
        answers.push((*line, *answer));
    }
    run(
        &["claude", "codex"],
        machine(&answers),
        Arc::new(Saved::default()),
    )
}

fn result(checks: &[SetupCheck], id: &str) -> (CheckState, Option<CheckReason>) {
    let check = checks.iter().find(|check| check.id == id).expect(id);
    (check.state, check.reason)
}

#[test]
fn a_ready_machine_has_nothing_to_do() {
    let checks = with(&[]);
    assert_eq!(
        checks
            .iter()
            .map(|check| check.id.as_str())
            .collect::<Vec<_>>(),
        ["claude", "codex", "github", "git", "node", "docker"]
    );
    assert!(checks.iter().all(SetupCheck::is_ready), "{checks:?}");
    assert_eq!(checks[2].account.as_deref(), Some("octo"));
    assert_eq!(checks[3].email.as_deref(), Some("me@example.com"));
    assert!(can_continue(&checks, true));
}

// setup-prerequisites-discoverability FR-001 and AC-003: only the search needs
// Python, so a machine without it can start all the same.
#[test]
fn a_missing_python_is_named_and_holds_nothing_back() {
    let found = vec!["/usr/bin/python3 is Python 3.9.6".to_owned()];
    let checks = run(
        &["claude", "codex"],
        machine(&ready_machine()),
        Arc::new(Saved {
            python_missing: Some(found.clone()),
            ..Saved::default()
        }),
    );
    let python = checks.last().unwrap();
    assert_eq!(python.id, "python");
    assert_eq!(python.reason, Some(CheckReason::NotInstalled));
    assert_eq!(python.versions.as_deref(), Some("Python 3.10 to 3.14"));
    assert_eq!(python.found, found);
    assert!(python.tool.is_none());
    assert!(can_continue(&checks, true));
}

// AC-009: what is missing and what could not be checked are told apart, each
// with its reason.
#[test]
fn each_gap_has_its_own_state_and_reason() {
    use CheckReason::*;
    use CheckState::*;
    let cases: &[(&str, &'static str, Answer, CheckState, CheckReason)] = &[
        (
            "claude",
            "claude --version",
            Err(io::ErrorKind::NotFound),
            Missing,
            NotInstalled,
        ),
        (
            "claude",
            "claude auth status --json",
            Ok((1, r#"{"loggedIn":false}"#)),
            Missing,
            NotSignedIn,
        ),
        (
            "claude",
            "claude auth status --json",
            Ok((1, "unknown command")),
            Unknown,
            CheckFailed,
        ),
        (
            "claude",
            "claude auth status --json",
            Err(io::ErrorKind::TimedOut),
            Unknown,
            TimedOut,
        ),
        (
            "codex",
            "codex login status",
            Ok((1, "Not logged in")),
            Missing,
            NotSignedIn,
        ),
        (
            "codex",
            "codex login status",
            Ok((1, "config error")),
            Unknown,
            CheckFailed,
        ),
        (
            "github",
            GH_TOKEN,
            Err(io::ErrorKind::NotFound),
            Missing,
            NotInstalled,
        ),
        ("github", GH_TOKEN, Ok((1, "")), Missing, NotSignedIn),
        ("github", GH_USER, Ok((1, "")), Unknown, Offline),
        (
            "github",
            GH_USER,
            Ok((1, "HTTP/2.0 401 Unauthorized\r\n\r\n{}")),
            Missing,
            NotSignedIn,
        ),
        (
            "github",
            GH_USER,
            Ok((1, "HTTP/2.0 502 Bad Gateway\r\n\r\n")),
            Unknown,
            CheckFailed,
        ),
        (
            "github",
            GH_USER,
            Err(io::ErrorKind::TimedOut),
            Unknown,
            TimedOut,
        ),
        (
            "git",
            "git --version",
            Err(io::ErrorKind::NotFound),
            Missing,
            NotInstalled,
        ),
        (
            "git",
            "git config --global --get user.name",
            Ok((1, "")),
            Missing,
            IdentityNeeded,
        ),
        (
            "git",
            "git config --global --get user.email",
            Ok((1, "")),
            Missing,
            IdentityNeeded,
        ),
    ];
    for (id, line, answer, state, reason) in cases {
        let checks = with(&[(*line, *answer)]);
        assert_eq!(
            result(&checks, id),
            (*state, Some(*reason)),
            "{line}: {answer:?}"
        );
        assert!(
            checks
                .iter()
                .filter(|check| check.id != *id)
                .all(SetupCheck::is_ready),
            "{line} changed another result: {checks:?}"
        );
    }
}

#[test]
fn a_github_sign_in_without_the_workflow_scope_names_it() {
    let checks = with(&[(
        GH_USER,
        Ok((
            0,
            "HTTP/2.0 200 OK\nX-Oauth-Scopes: gist, read:org, repo\n\n{\"login\":\"octo\"}",
        )),
    )]);
    assert_eq!(
        result(&checks, "github"),
        (CheckState::Missing, Some(CheckReason::PermissionNeeded))
    );
    assert_eq!(checks[2].missing, ["workflow"]);
    assert_eq!(checks[2].account.as_deref(), Some("octo"));
}

/// github-api-budget FR-012: the check of GitHub settles what every page is
/// told of the sign-in, and a check that could not run settles nothing.
#[test]
fn the_check_of_github_settles_the_sign_in_for_every_page() {
    use gwt_core::github_sign_in::{problem, SignInProblem};
    let home = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let ledger = gwt_core::github_budget::BudgetLedger::global();
    let settled = |change: Option<(&'static str, Answer)>| {
        settle_github_sign_in(&with(change.as_slice()));
        problem(&ledger)
    };
    let signed_out = Some(SignInProblem::SignedOut);
    assert_eq!(settled(Some((GH_TOKEN, Ok((1, ""))))), signed_out);
    let unreachable = Err(io::ErrorKind::TimedOut);
    assert_eq!(settled(Some((GH_USER, unreachable))), signed_out);
    let no_workflow = "HTTP/2.0 200 OK\nX-Oauth-Scopes: repo\n\n{\"login\":\"octo\"}";
    assert_eq!(
        settled(Some((GH_USER, Ok((0, no_workflow))))),
        Some(SignInProblem::PermissionMissing {
            missing: vec!["workflow".into()]
        })
    );
    assert_eq!(settled(None), None);
}

// first-run-setup AC-024: the answers are those of Claude Code 2.1.358 and of
// Codex signed in with a key.
#[test]
fn a_sign_in_that_is_billed_by_use_says_who_bills_it() {
    let billed = |changes: &[(&'static str, Answer)], id: &str| {
        let checks = with(changes);
        let check = checks.iter().find(|check| check.id == id).expect(id);
        assert_eq!(check.state, CheckState::Ready);
        check.tool.clone().expect(id).billed_by
    };
    for id in ["claude", "codex"] {
        assert_eq!(billed(&[], id), None, "{id} uses a plan");
    }
    let key = Ok((0, "Logged in using an API key - sk-***0000"));
    let codex = billed(&[("codex login status", key)], "codex");
    assert_eq!(codex.as_deref(), Some("OpenAI"));
    for (answer, who) in [
        (
            r#"{"loggedIn":true,"authMethod":"api_key","apiKeySource":"ANTHROPIC_API_KEY"}"#,
            "Anthropic",
        ),
        (
            r#"{"loggedIn":true,"authMethod":"third_party","apiProvider":"bedrock"}"#,
            "Your cloud provider",
        ),
    ] {
        let claude = billed(&[("claude auth status --json", Ok((0, answer)))], "claude");
        assert_eq!(claude.as_deref(), Some(who));
    }
}

// setup-prerequisites-discoverability AC-009.
#[test]
fn the_stand_in_for_git_on_a_new_mac_is_no_git() {
    for (said, expected) in [
        (
            "xcode-select: note: No developer tools were found, requesting install.",
            (CheckState::Missing, Some(CheckReason::NotInstalled)),
        ),
        (
            "xcrun: error: invalid active developer path (/Library/Developer/CommandLineTools)",
            (CheckState::Missing, Some(CheckReason::NotInstalled)),
        ),
        (
            "You have not agreed to the Xcode license agreements.",
            (CheckState::Unknown, Some(CheckReason::CheckFailed)),
        ),
    ] {
        let checks = with(&[("git --version", Ok((1, said)))]);
        assert_eq!(result(&checks, "git"), expected, "{said}");
    }
}

// setup-prerequisites-discoverability AC-010.
#[test]
fn a_command_is_named_only_where_its_package_manager_is() {
    let commands = |brew: Answer| {
        let mut checks = ["github", "node", "git"].map(|id| SetupCheck {
            install_command: Some(match id {
                "github" => "brew install gh".into(),
                "node" => "brew install node".into(),
                _ => "xcode-select --install".into(),
            }),
            ..SetupCheck::missing(id, CheckReason::NotInstalled)
        });
        let probe = machine(&[("brew --version", brew)]);
        leave_out_commands_that_cannot_run(&mut checks, probe.as_ref());
        checks.map(|check| check.install_command.is_some())
    };
    assert_eq!(commands(Ok((0, "Homebrew 5.0.0"))), [true, true, true]);
    assert_eq!(commands(Err(io::ErrorKind::NotFound)), [false, false, true]);
    assert_eq!(
        commands(Err(io::ErrorKind::TimedOut)),
        [true, true, true],
        "no answer does not mean that it is missing"
    );
}

#[test]
fn a_fine_grained_token_is_not_called_missing_a_scope() {
    for answer in [
        "HTTP/2.0 200 OK\n\n{\"login\":\"octo\"}",
        "HTTP/1.1 200 OK\nX-Oauth-Scopes: \n\n{\"login\":\"octo\"}",
    ] {
        let checks = with(&[(GH_USER, Ok((0, answer)))]);
        assert_eq!(result(&checks, "github"), (CheckState::Ready, None));
    }
}

#[test]
fn one_tool_is_enough_and_github_and_git_are_not_optional() {
    let not_installed = Err(io::ErrorKind::NotFound);
    assert!(can_continue(
        &with(&[("codex --version", not_installed)]),
        true
    ));
    assert!(!can_continue(
        &with(&[
            ("codex --version", not_installed),
            ("claude --version", not_installed),
        ]),
        true
    ));
    assert!(!can_continue(&with(&[(GH_TOKEN, Ok((1, "")))]), true));
    assert!(!can_continue(
        &with(&[("git --version", not_installed)]),
        true
    ));
    assert!(!can_continue(&with(&[]), false), "gwt's GitHub App");
}

#[test]
fn a_check_that_panics_leaves_the_others_alone() {
    let answers = machine(&ready_machine());
    let probe: Arc<Probe> = Arc::new(move |program: &str, args: &[&str]| {
        assert_ne!(program, "codex", "broken check");
        answers(program, args)
    });
    let checks = run(&["claude", "codex"], probe, Arc::new(Saved::default()));
    assert_eq!(
        result(&checks, "codex"),
        (CheckState::Unknown, Some(CheckReason::CheckFailed))
    );
    assert!(can_continue(&checks, true));
}

#[test]
fn the_github_sign_in_asks_for_the_workflow_permission() {
    let sign_in = github_login(false);
    assert_eq!(sign_in.program, "gh");
    assert_eq!(
        sign_in.args.join(" "),
        "auth login --hostname github.com --git-protocol https --web --scopes workflow"
    );
    assert_eq!(sign_in.remove_env, ["GH_TOKEN", "GITHUB_TOKEN"]);
    assert_eq!(
        github_login(true).args.join(" "),
        "auth refresh --hostname github.com --scopes workflow"
    );
}

#[test]
fn a_git_identity_is_checked_before_it_is_saved() {
    assert!(GitIdentity::checked(" ", "me@example.com").is_err());
    assert!(GitIdentity::checked("Me", "me").is_err());
    assert!(GitIdentity::checked("Me\nTwo", "me@example.com").is_err());
    assert!(GitIdentity::checked("Me <x>", "me@example.com").is_err());
    let identity = GitIdentity::checked(" Me ", " me@example.com ").unwrap();
    let saved = machine(&[
        ("git config --global user.name Me", Ok((0, ""))),
        ("git config --global user.email me@example.com", Ok((0, ""))),
    ]);
    identity.save(saved.as_ref()).unwrap();
    let refused = machine(&[("git config --global user.name Me", Ok((1, "")))]);
    assert!(identity.save(refused.as_ref()).is_err());
}

#[test]
fn a_missing_tool_comes_with_the_command_that_installs_it() {
    assert_eq!(
        install_command("codex", "linux").as_deref(),
        Some("curl -fsSL https://chatgpt.com/codex/install.sh | CODEX_NON_INTERACTIVE=1 sh")
    );
    assert_eq!(
        install_command("github", "macos").as_deref(),
        Some("brew install gh")
    );
    // No one command fits every Linux, so none is claimed.
    assert_eq!(install_command("git", "linux"), None);
    let missing = SetupCheck::missing("claude", CheckReason::NotInstalled);
    // What a person runs by hand is what gwt runs.
    let plan = missing.tool.unwrap().install.unwrap();
    assert_eq!(missing.install_command.as_ref(), Some(&plan.command));
    assert_eq!(plan.source, "claude.ai");
    let signed_out = SetupCheck::missing("claude", CheckReason::NotSignedIn);
    assert_eq!(signed_out.install_command, None);
    assert_eq!(signed_out.tool.unwrap().install, None);
}

// setup-prerequisites-discoverability AC-002.
#[test]
fn a_tool_npm_installs_names_node_while_it_is_missing() {
    let opencode = |npm: Answer| {
        run(
            &["claude", "opencode"],
            machine(&[
                ("opencode --version", Err(io::ErrorKind::NotFound)),
                ("claude --version", Err(io::ErrorKind::NotFound)),
                ("npm --version", npm),
            ]),
            Arc::new(Saved::default()),
        )
    };
    let checks = opencode(Err(io::ErrorKind::NotFound));
    assert_eq!(checks[1].needs_first.as_deref(), Some("node"));
    assert_eq!(
        checks[1].install_command.as_deref(),
        node_install_command(std::env::consts::OS)
    );
    // Claude Code has its own installer.
    assert_eq!(checks[0].needs_first, None);
    for present in [Ok((0, "11.0.0")), Err(io::ErrorKind::TimedOut)] {
        let checks = opencode(present);
        assert_eq!(checks[1].needs_first, None);
        assert!(checks[1].install_command.is_some());
    }
}

// tools-and-accounts AC-004: on an empty machine every supported tool is
// there, with a way to install it or the page that explains why not.
#[test]
fn an_empty_machine_lists_every_supported_tool() {
    let nothing: Arc<Probe> =
        Arc::new(|_: &str, _: &[&str]| Err(io::Error::from(io::ErrorKind::NotFound)));
    let checks = run(&setup_tools(), nothing, Arc::new(Saved::default()));
    let tools: Vec<_> = checks.iter().filter(|check| check.tool.is_some()).collect();
    assert_eq!(tools.len(), gwt_agent::builtin_agent_descriptors().len());
    for check in tools {
        assert_eq!(
            check.reason,
            Some(CheckReason::NotInstalled),
            "{}",
            check.id
        );
        let tool = check.tool.as_ref().unwrap();
        assert!(!tool.name.is_empty());
        assert!(
            tool.install.is_some() != tool.install_page.is_some(),
            "{}",
            check.id
        );
        // What npm installs waits for Node.js, and OpenClaw's own script runs
        // npm.
        let npm = check.id == "openclaw"
            || tool
                .install
                .as_ref()
                .is_some_and(|plan| plan.source == "npm");
        assert_eq!(check.needs_first.is_some(), npm, "{}", check.id);
    }
    assert!(!can_continue(&checks, true));
}

// tools-and-accounts AC-005: the checks run nothing but version and status
// commands, and a tool that cannot answer is never called signed out.
#[test]
fn each_tool_is_asked_only_in_the_way_its_vendor_documents() {
    use CheckReason::*;
    use CheckState::*;
    let one = |tool: &'static str, answers: &[(&str, Answer)], signed_in: bool| {
        let known = Saved {
            installed: vec!["zcode"],
            signed_in: if signed_in { vec![tool] } else { vec![] },
            ..Saved::default()
        };
        let checks = run(&[tool], machine(answers), Arc::new(known));
        let check = checks.into_iter().find(|check| check.id == tool).unwrap();
        (check.state, check.reason)
    };
    let version = Ok((0, "1.0.0"));
    let status = "agy login --status";
    for (code, expected) in [
        (0, (Ready, None)),
        (1, (Missing, Some(NotSignedIn))),
        (2, (Unknown, Some(CheckFailed))),
    ] {
        let answers = [("agy --version", version), (status, Ok((code, "")))];
        assert_eq!(one("agy", &answers, false), expected, "agy exits {code}");
    }
    for (code, expected) in [
        (0, (Ready, None)),
        (1, (Missing, Some(NotSignedIn))),
        // About to expire still works.
        (2, (Ready, None)),
    ] {
        let answers = [
            ("openclaw --version", version),
            ("openclaw models status --check", Ok((code, ""))),
        ];
        assert_eq!(one("openclaw", &answers, false), expected, "{code}");
    }
    for (tool, line) in [
        ("grok", "grok --version"),
        ("hermes", "hermes --version"),
        ("opencode", "opencode --version"),
    ] {
        assert_eq!(one(tool, &[(line, version)], true), (Ready, None));
        assert_eq!(
            one(tool, &[(line, version)], false),
            (Missing, Some(NotSignedIn))
        );
    }
    let copilot = [("copilot --version", version)];
    assert_eq!(one("gh", &copilot, true), (Ready, None));
    assert_eq!(one("gh", &copilot, false), (Unknown, Some(CheckFailed)));
    for (tool, line) in [("muse", "muse --version"), ("qwen", "qwen --version")] {
        assert_eq!(
            one(tool, &[(line, version)], false),
            (Unknown, Some(NoAnswer))
        );
    }
    // Its command can be the desktop app's, so nothing runs at all.
    assert_eq!(one("zcode", &[], false), (Unknown, Some(NoAnswer)));
}

#[test]
fn a_tool_that_cannot_do_the_work_is_not_enough_to_start() {
    let mut answers = ready_machine();
    answers.retain(|(line, _)| !line.starts_with("claude") && !line.starts_with("codex"));
    answers.push(("agy --version", Ok((0, "1.0.0"))));
    answers.push(("agy login --status", Ok((0, ""))));
    let checks = run(&["agy"], machine(&answers), Arc::new(Saved::default()));
    assert!(checks.iter().all(SetupCheck::is_ready), "{checks:?}");
    assert!(!can_continue(&checks, true));
}

#[test]
fn every_tool_with_a_sign_in_from_gwt_has_its_command() {
    for tool in setup_tools() {
        let way = SetupTool::read(tool, true).unwrap().sign_in;
        let command = tool_sign_in(tool);
        assert_eq!(command.is_ok(), way != SignInWay::Elsewhere, "{tool}");
        if way == SignInWay::InTool {
            assert!(command.unwrap().args.is_empty(), "{tool}");
        }
    }
    assert!(tool_sign_in("rm").is_err());
}

// tools-and-accounts FR-009: a usable tool names its accounts and takes more.
#[test]
fn a_tool_lists_every_account_signed_in_to_it() {
    let saved = Saved {
        added: vec![
            ("claude", "claude-2", "second@example.com", true),
            ("claude", "claude-3", "Claude Code 3", false),
            ("codex", "codex-2", "Codex 2", true),
        ],
        ..Saved::default()
    };
    let mut answers = ready_machine();
    answers.retain(|(line, _)| *line != "codex login status");
    answers.push(("codex login status", Ok((1, "Not logged in"))));
    answers.push(("agy --version", Ok((0, "1.0.0"))));
    answers.push(("agy login --status", Ok((0, ""))));
    let checks = run(
        &["claude", "codex", "agy"],
        machine(&answers),
        Arc::new(saved),
    );
    let tool = |id: &str| {
        let check = checks.iter().find(|check| check.id == id).expect(id);
        check.tool.clone().expect(id)
    };
    assert_eq!(
        tool("claude").accounts,
        ["me@example.com", "second@example.com"]
    );
    assert_eq!(
        tool("claude").add_account,
        Some(AddAccount::Unfinished("claude-3".into())),
        "an account left half way is finished before another is made"
    );
    assert_eq!(
        result(&checks, "codex"),
        (CheckState::Ready, None),
        "an account added in gwt is enough"
    );
    assert_eq!(tool("codex").accounts, ["Codex 2"]);
    assert_eq!(tool("codex").add_account, Some(AddAccount::New));
    assert_eq!(tool("agy").add_account, None, "it takes one account only");
}

#[test]
fn a_tool_that_is_not_usable_offers_no_other_account() {
    let checks = with(&[
        ("claude --version", Err(io::ErrorKind::NotFound)),
        ("codex login status", Ok((1, "Not logged in"))),
    ]);
    for id in ["claude", "codex"] {
        let check = checks.iter().find(|check| check.id == id).expect(id);
        let tool = check.tool.as_ref().expect(id);
        assert_eq!((tool.accounts.len(), &tool.add_account), (0, &None));
    }
}

#[test]
fn a_sign_in_without_a_name_goes_by_its_tool_beside_others() {
    let accounts = |added| {
        let saved = Saved {
            added,
            ..Saved::default()
        };
        let checks = run(&["codex"], machine(&ready_machine()), Arc::new(saved));
        checks[0].tool.clone().expect("tool").accounts
    };
    assert!(accounts(Vec::new()).is_empty());
    assert_eq!(
        accounts(vec![("codex", "codex-2", "Codex 2", true)]),
        ["Codex", "Codex 2"]
    );
    // The tool's own command tells no email address; its files do.
    assert_eq!(
        accounts(vec![("codex", "codex", "me@example.com", false)]),
        ["me@example.com"]
    );
    assert_eq!(
        accounts(vec![
            ("codex", "codex", "given Work", false),
            ("codex", "codex-2", "given Home", true)
        ]),
        ["Work", "Home"],
        "a name the person gave comes first"
    );
}

#[test]
fn accounts_are_named_by_email_until_the_person_names_them() {
    let home = tempfile::tempdir().expect("home");
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let known = ThisMachine {
        installed: Vec::new(),
    };
    let user_home = gwt_config::home::user_home().expect("home folder");
    std::fs::create_dir_all(user_home.join(".claude")).unwrap();
    std::fs::write(
        user_home.join(".claude.json"),
        r#"{"oauthAccount":{"emailAddress":" me@example.com "}}"#,
    )
    .unwrap();
    let own = |known: &ThisMachine| known.accounts("claude").remove(0);
    assert_eq!(own(&known).email.as_deref(), Some("me@example.com"));

    crate::execution_environments::mutate(|store| {
        store.register_account("claude");
        Ok(())
    })
    .expect("register");
    assert_eq!(own(&known).shown(), "me@example.com");
    crate::execution_environments::mutate(|store| {
        store.rename_account("claude", "Claude Code at work")?;
        Ok(())
    })
    .expect("rename");
    assert_eq!(own(&known).shown(), "Claude Code at work");
}
