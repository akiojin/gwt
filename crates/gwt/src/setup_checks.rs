//! What a machine needs before agents can work, checked for the first setup
//! (specs/gui/first-run-setup.md FR-015).
//!
//! Every check ends in one of three results. A check that could not run, for
//! instance offline or past its time limit, is [`CheckState::Unknown`]: it is
//! never reported as something missing. The reasons are codes, not sentences,
//! so the wording stays with the screen.
//!
//! The checks only read. Installing and signing in happen elsewhere, on a
//! press by the person.

use std::{
    io,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use gwt_core::process_console::{
    spawn_logged_blocking_with_deadline, ProcessKind, SpawnOptions, SpawnOutput,
};
use serde::{Deserialize, Serialize};

use crate::account_homes::AccountLogin;

/// Time limit shared by all commands of one check.
const CHECK_TIMEOUT: Duration = Duration::from_secs(12);
/// The tools the setup offers to install and sign in to.
pub const SETUP_TOOLS: [&str; 2] = ["claude", "codex"];
/// Token scopes gwt needs on GitHub: the repositories themselves, and changes
/// that touch their workflow files.
const REQUIRED_GITHUB_SCOPES: [&str; 2] = ["repo", "workflow"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    /// Nothing to do.
    Ready,
    /// The person has something to do; see the reason.
    Missing,
    /// The check could not tell.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckReason {
    NotInstalled,
    NotSignedIn,
    /// Signed in without a permission gwt needs; `missing` names it.
    PermissionNeeded,
    /// Git has no name or email address to record changes with.
    IdentityNeeded,
    Offline,
    TimedOut,
    /// The command ran and gave no usable answer.
    CheckFailed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SetupCheck {
    /// `claude`, `codex`, `github` or `git`.
    pub id: String,
    pub state: CheckState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<CheckReason>,
    /// Who is signed in, or the name Git records.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// The email address Git records.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// Permissions a GitHub sign-in lacks.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    /// The command that installs it by hand, while it is not installed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_command: Option<String>,
    /// What has to be installed before it can be (`node`), when that is
    /// missing too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_first: Option<String>,
}

impl SetupCheck {
    fn new(id: &str, state: CheckState, reason: Option<CheckReason>) -> Self {
        Self {
            id: id.to_owned(),
            state,
            reason,
            account: None,
            email: None,
            missing: Vec::new(),
            install_command: (reason == Some(CheckReason::NotInstalled))
                .then(|| install_command(id, std::env::consts::OS))
                .flatten(),
            needs_first: None,
        }
    }

    /// A tool known to be signed in.
    pub fn signed_in(tool: &str, account: Option<String>) -> Self {
        Self {
            account,
            ..Self::ready(tool)
        }
    }

    fn ready(id: &str) -> Self {
        Self::new(id, CheckState::Ready, None)
    }

    fn missing(id: &str, reason: CheckReason) -> Self {
        Self::new(id, CheckState::Missing, Some(reason))
    }

    fn unknown(id: &str, reason: CheckReason) -> Self {
        Self::new(id, CheckState::Unknown, Some(reason))
    }

    fn is_ready(&self) -> bool {
        self.state == CheckState::Ready
    }
}

/// How a person installs `id` in a terminal. Linux distributions differ, so
/// there only the npm tools have one command.
fn install_command(id: &str, os: &str) -> Option<String> {
    let command = match (id, os) {
        ("github", "macos") => "brew install gh",
        ("github", "windows") => "winget install --id GitHub.cli",
        ("git", "macos") => "xcode-select --install",
        ("git", "windows") => "winget install --id Git.Git",
        ("github" | "git", _) => return None,
        (tool, _) => {
            let package = gwt_agent::builtin_agent_descriptor_for_command(tool)?
                .distribution
                .npm_package()?;
            return Some(format!("npm install -g {package}"));
        }
    };
    Some(command.to_owned())
}

/// How a person installs Node.js in a terminal, where there is one way.
fn node_install_command(os: &str) -> Option<&'static str> {
    match os {
        "macos" => Some("brew install node"),
        "windows" => Some("winget install --id OpenJS.NodeJS.LTS"),
        _ => None,
    }
}

/// Whether the setup can go on to the Project Manager and the agents: GitHub,
/// Git and at least one agent tool are ready.
pub fn can_continue(checks: &[SetupCheck]) -> bool {
    let ready = |id: &str| {
        checks
            .iter()
            .any(|check| check.id == id && check.is_ready())
    };
    ready("github")
        && ready("git")
        && checks
            .iter()
            .any(|check| is_tool(&check.id) && check.is_ready())
}

fn is_tool(id: &str) -> bool {
    !matches!(id, "github" | "git")
}

/// Runs one command for a check. Tests replace it.
pub type Probe = dyn Fn(&str, &[&str]) -> io::Result<SpawnOutput> + Send + Sync;

/// Check everything at once. One check that fails or runs out of time leaves
/// the others alone.
pub fn run(tools: &[&str], probe: Arc<Probe>) -> Vec<SetupCheck> {
    let ids: Vec<String> = tools
        .iter()
        .copied()
        .chain(["github", "git"])
        .map(str::to_owned)
        .collect();
    let running: Vec<_> = ids
        .iter()
        .map(|id| {
            let (id, probe) = (id.clone(), Arc::clone(&probe));
            std::thread::Builder::new()
                .name(format!("setup-check-{id}"))
                .spawn(move || check(&id, probe.as_ref()))
        })
        .collect();
    ids.iter()
        .zip(running)
        .map(|(id, handle)| {
            handle
                .ok()
                .and_then(|handle| handle.join().ok())
                .unwrap_or_else(|| SetupCheck::unknown(id, CheckReason::CheckFailed))
        })
        .collect()
}

fn check(id: &str, probe: &Probe) -> SetupCheck {
    match id {
        "github" => check_github(probe),
        "git" => check_git(probe),
        tool => check_tool(tool, probe),
    }
}

/// The result for a command that did not run to its end.
fn not_run(id: &str, error: &io::Error) -> SetupCheck {
    match error.kind() {
        io::ErrorKind::NotFound => SetupCheck::missing(id, CheckReason::NotInstalled),
        io::ErrorKind::TimedOut => SetupCheck::unknown(id, CheckReason::TimedOut),
        _ => SetupCheck::unknown(id, CheckReason::CheckFailed),
    }
}

fn check_tool(tool: &str, probe: &Probe) -> SetupCheck {
    if let Err(error) = probe(tool, &["--version"]) {
        let mut check = not_run(tool, &error);
        // npm comes with Node.js. Without it an npm tool cannot be installed
        // from here either (setup-prerequisites-discoverability FR-001).
        if check.reason == Some(CheckReason::NotInstalled)
            && crate::agent_maintenance::installs_with_npm(tool)
            && matches!(probe("npm", &["--version"]), Err(error) if error.kind() == io::ErrorKind::NotFound)
        {
            check.needs_first = Some("node".into());
            check.install_command = node_install_command(std::env::consts::OS).map(str::to_owned);
        }
        return check;
    }
    match tool {
        "claude" => match probe(tool, &["auth", "status", "--json"]) {
            Err(error) => not_run(tool, &error),
            Ok(output) => {
                let answer = serde_json::from_str::<serde_json::Value>(output.stdout.trim()).ok();
                match answer.as_ref().and_then(|body| body["loggedIn"].as_bool()) {
                    Some(true) => SetupCheck {
                        account: answer.and_then(|body| body["email"].as_str().map(str::to_owned)),
                        ..SetupCheck::ready(tool)
                    },
                    Some(false) => SetupCheck::missing(tool, CheckReason::NotSignedIn),
                    None => SetupCheck::unknown(tool, CheckReason::CheckFailed),
                }
            }
        },
        "codex" => match probe(tool, &["login", "status"]) {
            Err(error) => not_run(tool, &error),
            Ok(output) if output.success() => SetupCheck::ready(tool),
            Ok(output) => {
                let said = format!("{}\n{}", output.stdout, output.stderr).to_lowercase();
                if said.contains("not logged in") {
                    SetupCheck::missing(tool, CheckReason::NotSignedIn)
                } else {
                    SetupCheck::unknown(tool, CheckReason::CheckFailed)
                }
            }
        },
        // No other tool answers without opening its own sign-in.
        _ => SetupCheck::unknown(tool, CheckReason::CheckFailed),
    }
}

fn check_github(probe: &Probe) -> SetupCheck {
    let id = "github";
    match probe("gh", &["auth", "token", "--hostname", "github.com"]) {
        Err(error) => return not_run(id, &error),
        Ok(output) if !output.success() || output.stdout.trim().is_empty() => {
            return SetupCheck::missing(id, CheckReason::NotSignedIn)
        }
        Ok(_) => {}
    }
    // The answer's headers name the scopes, so one request settles both who is
    // signed in and what they allowed.
    let output = match probe("gh", &["api", "--hostname", "github.com", "-i", "user"]) {
        Err(error) => return not_run(id, &error),
        Ok(output) => output,
    };
    let Some(answer) = GithubAnswer::parse(&output.stdout) else {
        return SetupCheck::unknown(id, CheckReason::Offline);
    };
    match answer.status {
        200 => {}
        401 => return SetupCheck::missing(id, CheckReason::NotSignedIn),
        _ => return SetupCheck::unknown(id, CheckReason::CheckFailed),
    }
    // A fine-grained token lists no scopes. What it allows shows only on
    // the repository itself, which is checked when a project opens.
    let missing: Vec<String> = answer.scopes.map_or_else(Vec::new, |scopes| {
        REQUIRED_GITHUB_SCOPES
            .iter()
            .filter(|needed| !scopes.iter().any(|scope| scope == *needed))
            .map(|needed| (*needed).to_owned())
            .collect()
    });
    let result = if missing.is_empty() {
        SetupCheck::ready(id)
    } else {
        SetupCheck::missing(id, CheckReason::PermissionNeeded)
    };
    SetupCheck {
        account: answer.body["login"].as_str().map(str::to_owned),
        missing,
        ..result
    }
}

/// What `gh api -i user` printed: status line, headers, body.
pub(crate) struct GithubAnswer {
    pub(crate) status: u16,
    scopes: Option<Vec<String>>,
    /// `Null` when the answer is not JSON.
    pub(crate) body: serde_json::Value,
}

impl GithubAnswer {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        let status = lines
            .next()?
            .strip_prefix("HTTP/")?
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()?;
        let mut scopes = None;
        for line in lines.by_ref() {
            let line = line.trim();
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("x-oauth-scopes") {
                    let listed: Vec<String> = value
                        .split(',')
                        .map(|scope| scope.trim().to_owned())
                        .filter(|scope| !scope.is_empty())
                        .collect();
                    // Fine-grained and app tokens send the header empty.
                    scopes = (!listed.is_empty()).then_some(listed);
                }
            }
        }
        let body = lines.collect::<Vec<_>>().join("\n");
        Some(Self {
            status,
            scopes,
            body: serde_json::from_str(&body).unwrap_or_default(),
        })
    }
}

fn check_git(probe: &Probe) -> SetupCheck {
    let id = "git";
    if let Err(error) = probe("git", &["--version"]) {
        return not_run(id, &error);
    }
    let read = |key: &str| -> io::Result<Option<String>> {
        let output = probe("git", &["config", "--global", "--get", key])?;
        let value = output.stdout.trim();
        Ok((output.success() && !value.is_empty()).then(|| value.to_owned()))
    };
    let (name, email) = match (read("user.name"), read("user.email")) {
        (Ok(name), Ok(email)) => (name, email),
        (Err(error), _) | (_, Err(error)) => return not_run(id, &error),
    };
    let result = if name.is_some() && email.is_some() {
        SetupCheck::ready(id)
    } else {
        SetupCheck::missing(id, CheckReason::IdentityNeeded)
    };
    SetupCheck {
        account: name,
        email,
        ..result
    }
}

/// The command that signs `gh` in through the browser, or that adds the
/// permissions the present sign-in lacks.
pub fn github_login(add_permission: bool) -> AccountLogin {
    let mut args = if add_permission {
        vec!["auth", "refresh", "--hostname", "github.com"]
    } else {
        vec![
            "auth",
            "login",
            "--hostname",
            "github.com",
            "--git-protocol",
            "https",
            "--web",
        ]
    };
    args.extend(["--scopes", "workflow"]);
    AccountLogin {
        program: "gh".into(),
        args: args.into_iter().map(str::to_owned).collect(),
        env: Default::default(),
        // With a token in the environment `gh` refuses to store a sign-in.
        remove_env: ["GH_TOKEN", "GITHUB_TOKEN"].map(str::to_owned).to_vec(),
    }
}

/// The name and email address Git records changes with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitIdentity {
    pub name: String,
    pub email: String,
}

impl GitIdentity {
    /// Trimmed, or the reason it cannot be saved.
    pub fn checked(name: &str, email: &str) -> Result<Self, &'static str> {
        let (name, email) = (name.trim(), email.trim());
        let printable = |value: &str| !value.chars().any(char::is_control);
        if name.is_empty() || !printable(name) || name.contains(['<', '>']) {
            return Err("Enter a name.");
        }
        let shaped = email
            .split_once('@')
            .is_some_and(|(user, host)| !user.is_empty() && !host.is_empty());
        if !shaped || !printable(email) || email.contains(['<', '>', ' ']) {
            return Err("Enter an email address.");
        }
        Ok(Self {
            name: name.to_owned(),
            email: email.to_owned(),
        })
    }

    /// Save it for every repository of this user.
    pub fn save(&self, probe: &Probe) -> Result<(), String> {
        for (key, value) in [("user.name", &self.name), ("user.email", &self.email)] {
            let output = probe("git", &["config", "--global", key, value])
                .map_err(|error| format!("Could not save {key}: {error}"))?;
            if !output.success() {
                return Err(format!("Could not save {key}: {}", output.stderr.trim()));
            }
        }
        Ok(())
    }
}

/// Run the commands of the checks with the environment agents launch in.
pub fn host_probe(config_path: &Path, cwd: &Path) -> Result<Arc<Probe>, String> {
    let (env, remove) = gwt_agent::LaunchEnvironment::from_active_profile(
        config_path,
        gwt_agent::LaunchRuntimeTarget::Host,
    )?
    .into_parts();
    let cwd = cwd.to_path_buf();
    Ok(Arc::new(move |program: &str, args: &[&str]| {
        let mut options = SpawnOptions::new(format!("setup check: {program}"))
            .current_dir(&cwd)
            .inherit_env(false)
            // The answers hold a token and an email address.
            .capture(true, true)
            .forward_output(false);
        for (key, value) in &env {
            options = options.env(key, value);
        }
        for key in &remove {
            options = options.env_remove(key);
        }
        options = options
            .env("GH_PROMPT_DISABLED", "1")
            .env("GIT_TERMINAL_PROMPT", "0");
        let kind = match program {
            "gh" => ProcessKind::Gh,
            "git" => ProcessKind::Git,
            _ => ProcessKind::AgentBootstrap,
        };
        spawn_logged_blocking_with_deadline(
            &gwt_core::process_console::global(),
            kind,
            program,
            args,
            options,
            Instant::now() + CHECK_TIMEOUT,
        )
    }))
}

#[cfg(test)]
#[path = "setup_checks/tests.rs"]
mod tests;
