//! What an agent gets when it starts in a project that writes with one
//! identity for each agent (FR-011, FR-012, FR-014, FR-030).
//!
//! `git push` asks `gwtd` for a token, commits carry the App's account, and
//! the agent's own `gh` can only read. The person's login and git settings
//! are neither handed over nor changed. No token is put in a file or in the
//! environment.

use std::{
    collections::{BTreeMap, HashMap},
    io::{self, Read as _, Write as _},
    path::{Path, PathBuf},
};

use gwt_core::github_identity::{SEAT_TOKEN, TOKEN_VARIABLES};
use sha2::{Digest, Sha256};

use super::{
    engine::TokenUse,
    identity::{self, Writer},
    worker::unix_now,
    AppHolder, AppLedger, SetupStatus,
};

/// `gwtd __internal git-credential <get|store|erase>`.
pub const CREDENTIAL_COMMAND: &str = "git-credential";
/// `gwtd __internal gh …`.
pub const GH_COMMAND: &str = "gh";
const GIT_CONFIG: &str = "GIT_CONFIG_GLOBAL";

const POSIX_GH: &str = "#!/bin/sh\nexec \"${GWT_BIN_PATH:-gwtd}\" __internal gh \"$@\"\n";
const WINDOWS_GH: &str = "@echo off\r\nsetlocal\r\n\
     if not defined GWT_BIN_PATH set \"GWT_BIN_PATH=gwtd\"\r\n\
     \"%GWT_BIN_PATH%\" __internal gh %*\r\n";

/// Give the launch of `holder` its identity. Does nothing in a project that
/// writes with the person's login. An error keeps the agent from starting.
pub fn prepare(
    project_root: &Path,
    holder: Option<AppHolder>,
    docker: bool,
    env: &mut HashMap<String, String>,
) -> Result<(), String> {
    let ledger = super::load(&super::ledger_path()).map_err(|error| error.to_string())?;
    if ledger.projects.is_empty() {
        return Ok(());
    }
    let key = gwt_core::paths::project_scope_hash(project_root).to_string();
    let Some(project) = ledger.projects.get(&key) else {
        return Ok(());
    };
    if docker {
        return Err(
            "This project writes to GitHub as each agent, which is not possible from a container. \
             Start the agent on this computer, or switch the project back to your own login."
                .to_string(),
        );
    }
    let account = commit_account(&ledger, holder.as_ref(), &project.repository, unix_now())?;
    let home = home_dir().ok_or("gwt could not find your home folder.")?;
    let config = install_git_config(&project.repository, &home, env)?;
    let shims = install_gh()?;
    gwt_agent::prepare::prepend_dir_to_path(env, &shims);
    env.insert(GIT_CONFIG.into(), config.display().to_string());
    for role in ["AUTHOR", "COMMITTER"] {
        env.insert(format!("GIT_{role}_NAME"), account.name.clone());
        env.insert(format!("GIT_{role}_EMAIL"), account.email.clone());
    }
    // A `gh` that does not go through gwt must fail, not use the login.
    for name in TOKEN_VARIABLES {
        env.insert(name.into(), SEAT_TOKEN.into());
    }
    Ok(())
}

/// Whether this computer and `repository` allow commits and pushes as an App,
/// as far as the App itself cannot tell.
pub(super) fn usable_here(repository: &str) -> Result<(), String> {
    let version = gwt_core::process::hidden_command("git")
        .arg("--version")
        .output()
        .map_err(|_| "git is not installed.")?;
    if !reads_seat_config(&String::from_utf8_lossy(&version.stdout)) {
        return Err("Agents need git 2.32 or newer to write as their own GitHub App.".to_string());
    }
    // An App may not read the branch protection, so the person's login does.
    // Without a protection GitHub answers 404 and nothing is required.
    let read = |path: String, filter: &str| {
        gwt_core::process_console::spawn_logged_blocking(
            &gwt_core::process_console::global(),
            gwt_core::process_console::ProcessKind::Gh,
            "gh",
            &["api", &path, "--jq", filter],
            gwt_core::process_console::SpawnOptions::new("gh api branch protection")
                .forward_output(false),
        )
        .ok()
        .filter(|output| output.success())
        .map(|output| output.stdout.trim().to_string())
    };
    let signed = read(format!("repos/{repository}"), ".default_branch").and_then(|branch| {
        read(
            format!("repos/{repository}/branches/{branch}/protection"),
            ".required_signatures.enabled",
        )
    });
    if signed.as_deref() == Some("true") {
        return Err(super::engine::SIGNATURES_REQUIRED.to_string());
    }
    Ok(())
}

/// `GIT_CONFIG_GLOBAL` exists since git 2.32.
fn reads_seat_config(version: &str) -> bool {
    let mut numbers = version
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|part| part.parse::<u32>().ok());
    (numbers.next(), numbers.next()) >= (Some(2), Some(32))
}

#[derive(Debug, PartialEq, Eq)]
struct CommitAccount {
    name: String,
    email: String,
}

fn commit_account(
    ledger: &AppLedger,
    holder: Option<&AppHolder>,
    repository: &str,
    now: u64,
) -> Result<CommitAccount, String> {
    let holder = holder.ok_or(
        "This project writes to GitHub as each agent, but this start names none. Start one of your agents.",
    )?;
    let ready = ledger.active(holder).filter(|record| {
        matches!(
            record.status(repository, now),
            SetupStatus::Ready | SetupStatus::WriteStopped
        )
    });
    // GitHub links a commit to the account only with its ID in the address.
    match ready.and_then(|record| Some((record.bot_login()?, record.bot_user_id?))) {
        Some((login, id)) => Ok(CommitAccount {
            email: format!("{id}+{login}@users.noreply.github.com"),
            name: login,
        }),
        None => Err(
            "This project writes to GitHub as each agent, and this agent's GitHub App is not ready. \
             Finish it in the agent settings first."
                .to_string(),
        ),
    }
}

fn home_dir() -> Option<PathBuf> {
    gwt_core::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

/// The variables for a push that gwt itself makes. `service` says that it is
/// gwt's own work, whatever terminal gwt was started from.
pub(super) fn git_environment(
    repository: &str,
    service: bool,
) -> Result<Vec<(String, String)>, String> {
    let home = home_dir().ok_or("gwt could not find your home folder.")?;
    let config = install_git_config(repository, &home, &HashMap::new())?;
    let gwtd = super::worker::gwtd().ok_or("gwt could not find its background program.")?;
    let mut answer = vec![
        (GIT_CONFIG.to_string(), config.display().to_string()),
        (
            gwt_agent::session::GWT_BIN_PATH_ENV.to_string(),
            gwtd.display().to_string(),
        ),
        ("GIT_TERMINAL_PROMPT".to_string(), "0".to_string()),
    ];
    if service {
        answer.push((gwt_agent::GWT_SESSION_ID_ENV.to_string(), String::new()));
    }
    Ok(answer)
}

/// Write the git settings of the seats of `repository`. They read the
/// person's own settings first and change only how git reaches this repository.
fn install_git_config(
    repository: &str,
    home: &Path,
    env: &HashMap<String, String>,
) -> Result<PathBuf, String> {
    // A launch lists only what differs from gwt's own environment.
    let set = |name: &str| {
        env.get(name)
            .cloned()
            .or_else(|| gwt_core::env::var(name).ok())
            .filter(|value| !value.is_empty())
    };
    let xdg = set("XDG_CONFIG_HOME")
        .map_or_else(|| home.join(".config"), PathBuf::from)
        .join("git/config");
    // The order git reads them in.
    let own = match set(GIT_CONFIG) {
        Some(path) => vec![PathBuf::from(path)],
        None => vec![xdg, home.join(".gitconfig")],
    };
    let name = hex::encode(Sha256::digest(repository.to_ascii_lowercase().as_bytes()));
    let path = super::ledger_path()
        .with_file_name("github-seats")
        .join(format!("{}.gitconfig", &name[..16]));
    // A seat that starts another one passes this very file on.
    if !own.contains(&path) {
        write_if_changed(&path, &git_config(repository, &own))?;
    }
    Ok(path)
}

fn git_config(repository: &str, own: &[PathBuf]) -> String {
    let quoted = |value: &str| format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""));
    let includes: String = own
        .iter()
        .map(|path| format!("\tpath = {}\n", quoted(&path.to_string_lossy())))
        .collect();
    // Longer than any host-wide rule of the person's, so it wins over one
    // that would send the push through their SSH key.
    let rewrites: String = [
        "https://github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
    ]
    .iter()
    .flat_map(|base| {
        ["insteadOf", "pushInsteadOf"]
            .map(|rule| format!("\t{rule} = {}\n", quoted(&format!("{base}{repository}"))))
    })
    .collect();
    let helper = quoted(&format!(
        "!\"$GWT_BIN_PATH\" __internal {CREDENTIAL_COMMAND}"
    ));
    format!(
        "# Written by gwt for the agents of {repository}. Do not edit.\n\
         [include]\n{includes}\
         [url {url}]\n{rewrites}\
         [credential \"https://github.com\"]\n\thelper =\n\thelper = {helper}\n\
         [commit]\n\tgpgSign = false\n\
         [tag]\n\tgpgSign = false\n",
        url = quoted(&format!("https://github.com/{repository}")),
    )
}

/// Put gwt's `gh` in a directory of its own, which only these seats have on
/// their `PATH`.
fn install_gh() -> Result<PathBuf, String> {
    let dir = shim_dir();
    write_if_changed(&dir.join("gh"), POSIX_GH)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.join("gh"), std::fs::Permissions::from_mode(0o755))
            .map_err(|error| error.to_string())?;
    }
    if cfg!(windows) {
        write_if_changed(&dir.join("gh.cmd"), WINDOWS_GH)?;
    }
    Ok(dir)
}

fn shim_dir() -> PathBuf {
    gwt_core::paths::gwt_command_dir().join("agent-github")
}

fn write_if_changed(path: &Path, content: &str) -> Result<(), String> {
    if std::fs::read(path).is_ok_and(|found| found == content.as_bytes()) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    gwt_core::atomic_file::write_atomic(path, content.as_bytes()).map_err(|error| error.to_string())
}

/// Answer git's question for a GitHub login (the credential helper protocol).
pub fn answer_git(verb: &str, root: &Path) -> i32 {
    let mut question = String::new();
    if verb != "get" || io::stdin().read_to_string(&mut question).is_err() {
        // gwt keeps its tokens itself.
        return 0;
    }
    let answer = credential(
        &question,
        identity::writer_for(root, false),
        |writer| identity::token(writer, TokenUse::Push),
        personal_credential,
    );
    let (text, code) = match answer {
        Ok(text) => (text, 0),
        Err(reason) => {
            eprintln!("gwt: {reason}");
            // Git must neither ask another helper nor the person.
            ("quit=1\n".to_string(), 1)
        }
    };
    let _ = io::stdout().write_all(text.as_bytes());
    code
}

fn credential(
    question: &str,
    writer: Result<Option<Writer>, String>,
    token: impl FnOnce(&Writer) -> Result<String, String>,
    personal: impl FnOnce(&str) -> Result<String, String>,
) -> Result<String, String> {
    let asked: BTreeMap<_, _> = question
        .lines()
        .filter_map(|line| line.split_once('='))
        .collect();
    if asked.get("protocol") != Some(&"https") || asked.get("host") != Some(&"github.com") {
        return Ok(String::new());
    }
    match writer? {
        Some(writer) => {
            token(&writer).map(|token| format!("username=x-access-token\npassword={token}\n"))
        }
        // The project went back to the person's login while the agent runs.
        None => personal(question),
    }
}

fn personal_credential(question: &str) -> Result<String, String> {
    const FAILED: &str = "git could not read your GitHub login.";
    let mut child = gwt_core::process::hidden_command("git")
        .args(["credential", "fill"])
        .env_remove(GIT_CONFIG)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .map_err(|_| FAILED)?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(format!("{}\n\n", question.trim_end()).as_bytes())
            .map_err(|_| FAILED)?;
    }
    let output = child.wait_with_output().map_err(|_| FAILED)?;
    if !output.status.success() {
        return Err(FAILED.to_string());
    }
    String::from_utf8(output.stdout).map_err(|_| FAILED.to_string())
}

/// Run the real `gh` for an agent, with a token that can only read.
pub fn run_gh(args: &[String], root: &Path) -> i32 {
    match gh_command(args, root) {
        Ok(mut command) => match command.status() {
            Ok(status) => status.code().unwrap_or(1),
            Err(error) => {
                eprintln!("gwt: gh could not be started: {error}");
                1
            }
        },
        Err(reason) => {
            eprintln!("gwt: {reason}");
            1
        }
    }
}

fn gh_command(args: &[String], root: &Path) -> Result<std::process::Command, String> {
    let shims = shim_dir();
    let path = gwt_core::env::var_os("PATH").unwrap_or_default();
    let rest: Vec<_> = std::env::split_paths(&path)
        .filter(|dir| *dir != shims)
        .collect();
    let path = std::env::join_paths(rest).map_err(|error| error.to_string())?;
    let gh = which::which_in("gh", Some(&path), root).map_err(|_| "gh is not installed.")?;
    let mut command = gwt_core::process::hidden_command(gh);
    command.args(args).env("PATH", path);
    if let Some(writer) = identity::writer_for(root, false)? {
        for name in TOKEN_VARIABLES {
            command.env_remove(name);
        }
        command.env(
            TOKEN_VARIABLES[0],
            identity::token(&writer, TokenUse::Read)?,
        );
    }
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github_apps::{AppRecord, KeyState, RegisteredApp, RepositoryCheck};

    const REPOSITORY: &str = "octo/tool";
    const QUESTION: &str = "protocol=https\nhost=github.com\n";

    fn sage() -> AppHolder {
        AppHolder::Member {
            member_id: "sage".into(),
        }
    }

    fn writer() -> Writer {
        Writer {
            holder: sage(),
            repository: REPOSITORY.into(),
        }
    }

    fn ready_ledger() -> AppLedger {
        AppLedger {
            apps: vec![AppRecord {
                record_id: "one".into(),
                holder: sage(),
                label: "Sage".into(),
                account: "octo".into(),
                organization: false,
                repository: REPOSITORY.into(),
                proposed_name: "sage-gwt".into(),
                pending: None,
                app: Some(RegisteredApp {
                    app_id: 77,
                    name: "Sage".into(),
                    slug: "sage-gwt".into(),
                    account: "octo".into(),
                }),
                key: KeyState::Stored,
                bot_user_id: Some(4242),
                repositories: BTreeMap::from([(
                    REPOSITORY.to_string(),
                    RepositoryCheck {
                        installed: true,
                        ..Default::default()
                    },
                )]),
                write_stop: None,
                removal: None,
            }],
            ..Default::default()
        }
    }

    /// AC-002, AC-009: commits carry the App's account, and an agent without
    /// a ready App does not start.
    #[test]
    fn a_seat_commits_as_its_app_or_does_not_start() {
        let mut ledger = ready_ledger();
        let account = |ledger: &AppLedger, holder: Option<&AppHolder>| {
            commit_account(ledger, holder, REPOSITORY, 1)
        };
        assert_eq!(
            account(&ledger, Some(&sage())).unwrap(),
            CommitAccount {
                name: "sage-gwt[bot]".into(),
                email: "4242+sage-gwt[bot]@users.noreply.github.com".into(),
            }
        );
        assert!(account(&ledger, Some(&AppHolder::Pm)).is_err());
        assert!(account(&ledger, None).is_err());
        ledger.apps[0].key = KeyState::Missing;
        assert!(account(&ledger, Some(&sage())).is_err());
    }

    /// AC-006, AC-010: only a switched project changes a start, and what it
    /// adds holds no token.
    #[test]
    fn only_a_switched_project_changes_a_start() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let user = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let _user = gwt_core::test_support::ScopedEnvOverride::set(user, home.path());
        let root = home.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let start = |holder, docker| {
            let mut env = HashMap::from([("PATH".to_string(), "bin".to_string())]);
            prepare(&root, holder, docker, &mut env).map(|()| env)
        };
        let mut ledger = ready_ledger();
        super::super::save(&super::super::ledger_path(), &ledger).unwrap();
        assert_eq!(start(Some(sage()), false).unwrap().len(), 1);
        assert_eq!(start(None, true).unwrap().len(), 1);

        ledger.projects.insert(
            gwt_core::paths::project_scope_hash(&root).to_string(),
            crate::github_apps::SeparatedProject {
                repository: REPOSITORY.into(),
            },
        );
        super::super::save(&super::super::ledger_path(), &ledger).unwrap();
        let env = start(Some(sage()), false).unwrap();
        assert_eq!(env["GIT_AUTHOR_NAME"], "sage-gwt[bot]");
        assert_eq!(env["GIT_COMMITTER_NAME"], "sage-gwt[bot]");
        assert_eq!(env["GH_TOKEN"], SEAT_TOKEN);
        assert!(env["PATH"].starts_with(&shim_dir().display().to_string()));
        assert!(shim_dir().join("gh").is_file());
        assert!(Path::new(&env[GIT_CONFIG]).is_file());
        assert!(!home.path().join(".gitconfig").exists());
        assert!(start(None, false).is_err());
        assert!(start(Some(AppHolder::Pm), false).is_err());
        assert!(start(Some(sage()), true).unwrap_err().contains("container"));
    }

    /// AC-005: a token that cannot be had is an error, and the person's login
    /// is asked only once the project is back on it.
    #[test]
    fn a_push_never_falls_back_to_the_login() {
        let login = |_: &str| -> Result<String, String> { panic!("the login was asked") };
        assert_eq!(
            credential(QUESTION, Ok(Some(writer())), |_| Ok("t".into()), login).unwrap(),
            "username=x-access-token\npassword=t\n"
        );
        assert_eq!(
            credential(QUESTION, Ok(Some(writer())), |_| Err("no".into()), login),
            Err("no".into())
        );
        assert_eq!(
            credential(QUESTION, Err("who".into()), |_| Ok("t".into()), login),
            Err("who".into())
        );
        let token = |_: &Writer| -> Result<String, String> { panic!("a token was asked") };
        assert_eq!(
            credential(QUESTION, Ok(None), token, |_| Ok("own".into())),
            Ok("own".into())
        );
        for other in [
            "protocol=https\nhost=example.com\n",
            "protocol=ssh\nhost=github.com\n",
        ] {
            assert_eq!(
                credential(other, Ok(Some(writer())), token, login),
                Ok(String::new())
            );
        }
    }

    #[test]
    fn an_old_git_is_refused() {
        for (version, fits) in [
            ("git version 2.32.0", true),
            ("git version 2.50.1 (Apple Git-155)", true),
            ("git version 3.0.0.windows.1", true),
            ("git version 2.31.9", false),
            ("", false),
        ] {
            assert_eq!(reads_seat_config(version), fits, "{version}");
        }
    }

    /// FR-011: git itself reads the settings as meant, whatever the person
    /// set up for all of GitHub.
    #[test]
    fn git_reaches_the_repository_only_through_gwt() {
        let home = tempfile::tempdir().unwrap();
        let own = home.path().join(".gitconfig");
        std::fs::write(
            &own,
            "[user]\n\tname = Person\n\
             [url \"git@github.com:\"]\n\tinsteadOf = https://github.com/\n\tpushInsteadOf = https://github.com/\n\
             [credential]\n\thelper = store\n[commit]\n\tgpgSign = true\n",
        )
        .unwrap();
        let config = home.path().join("seat.gitconfig");
        std::fs::write(&config, git_config(REPOSITORY, &[own])).unwrap();
        let git = |args: &[&str]| {
            let output = gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(home.path())
                .env(GIT_CONFIG, &config)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .unwrap();
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        };
        assert_eq!(git(&["config", "user.name"]), "Person");
        assert_eq!(git(&["config", "commit.gpgsign"]), "false");
        for url in [
            "https://github.com/octo/tool.git",
            "git@github.com:octo/tool.git",
            "ssh://git@github.com/octo/tool.git",
        ] {
            git(&["init", "-q", "repo"]);
            let repo = |args: &[&str]| git(&[&["-C", "repo"][..], args].concat());
            repo(&["remote", "remove", "origin"]);
            repo(&["remote", "add", "origin", url]);
            for push in [
                &["remote", "get-url", "origin"][..],
                &["remote", "get-url", "--push", "origin"],
            ] {
                assert_eq!(repo(push), "https://github.com/octo/tool.git", "{url}");
            }
        }
        let helpers = git(&[
            "config",
            "--get-urlmatch",
            "credential.helper",
            "https://github.com",
        ]);
        assert_eq!(helpers, "!\"$GWT_BIN_PATH\" __internal git-credential");
    }
}
