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
    ]
}

fn with(changes: &[(&'static str, Answer)]) -> Vec<SetupCheck> {
    let mut answers = ready_machine();
    for (line, answer) in changes {
        answers.retain(|(known, _)| known != line);
        answers.push((*line, *answer));
    }
    run(&["claude", "codex"], machine(&answers))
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
        ["claude", "codex", "github", "git"]
    );
    assert!(checks.iter().all(SetupCheck::is_ready), "{checks:?}");
    assert_eq!(checks[2].account.as_deref(), Some("octo"));
    assert_eq!(checks[3].email.as_deref(), Some("me@example.com"));
    assert!(can_continue(&checks));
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
    assert!(can_continue(&with(&[("codex --version", not_installed)])));
    assert!(!can_continue(&with(&[
        ("codex --version", not_installed),
        ("claude --version", not_installed),
    ])));
    assert!(!can_continue(&with(&[(GH_TOKEN, Ok((1, "")))])));
    assert!(!can_continue(&with(&[("git --version", not_installed)])));
}

#[test]
fn a_check_that_panics_leaves_the_others_alone() {
    let answers = machine(&ready_machine());
    let probe: Arc<Probe> = Arc::new(move |program: &str, args: &[&str]| {
        assert_ne!(program, "codex", "broken check");
        answers(program, args)
    });
    let checks = run(&["claude", "codex"], probe);
    assert_eq!(
        result(&checks, "codex"),
        (CheckState::Unknown, Some(CheckReason::CheckFailed))
    );
    assert!(can_continue(&checks));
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
        Some("npm install -g @openai/codex")
    );
    assert_eq!(
        install_command("github", "macos").as_deref(),
        Some("brew install gh")
    );
    // No one command fits every Linux, so none is claimed.
    assert_eq!(install_command("git", "linux"), None);
    let missing = SetupCheck::missing("claude", CheckReason::NotInstalled);
    assert!(missing
        .install_command
        .unwrap()
        .starts_with("npm install -g "));
    let signed_out = SetupCheck::missing("claude", CheckReason::NotSignedIn);
    assert_eq!(signed_out.install_command, None);
}

// setup-prerequisites-discoverability AC-002.
#[test]
fn a_tool_npm_installs_names_node_while_it_is_missing() {
    let codex = |npm: Answer| {
        with(&[
            ("codex --version", Err(io::ErrorKind::NotFound)),
            ("claude --version", Err(io::ErrorKind::NotFound)),
            ("npm --version", npm),
        ])
    };
    let checks = codex(Err(io::ErrorKind::NotFound));
    assert_eq!(checks[1].needs_first.as_deref(), Some("node"));
    assert_eq!(
        checks[1].install_command.as_deref(),
        node_install_command(std::env::consts::OS)
    );
    // Claude Code has its own installer.
    assert_eq!(checks[0].needs_first, None);
    for present in [Ok((0, "11.0.0")), Err(io::ErrorKind::TimedOut)] {
        let checks = codex(present);
        assert_eq!(checks[1].needs_first, None);
        assert!(checks[1].install_command.is_some());
    }
}
