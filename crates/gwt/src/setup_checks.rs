//! What a machine needs before agents can work, checked for the first setup
//! (first-run-setup FR-015).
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

use gwt_core::{
    process_console::{
        spawn_logged_blocking_with_deadline, ProcessKind, SpawnOptions, SpawnOutput,
    },
    runtime::{project_index_python_missing, python_install_command, SUPPORTED_PYTHON_VERSIONS},
};
use serde::{Deserialize, Serialize};

use crate::{
    account_homes::{self, AccountLogin, SignIn},
    agent_maintenance::{install_plan, InstallPlan},
    execution_environments::api_key_accounts,
};

/// Time limit shared by all commands of one check.
const CHECK_TIMEOUT: Duration = Duration::from_secs(12);
/// The tools the setup offers to install and sign in to: every supported one.
pub fn setup_tools() -> Vec<&'static str> {
    gwt_agent::builtin_agent_descriptors()
        .iter()
        .map(|descriptor| descriptor.command)
        .collect()
}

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
    /// The tool is installed and has no way to say whether it is signed in.
    NoAnswer,
}

/// How a person signs in to a tool from the setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SignInWay {
    /// gwt opens the tool's sign-in in a terminal.
    Terminal,
    /// gwt opens the tool itself, which asks on its first start.
    InTool,
    /// Not from gwt.
    Elsewhere,
}

/// What "add an account" does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AddAccount {
    /// Makes a new account of the tool.
    New,
    /// Goes on with the account of this id, added before and never signed in.
    Unfinished(String),
}

/// Paying by use with an API key instead of signing in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ApiKeyWay {
    /// The company that gives out the keys and bills their use.
    pub service: String,
    /// Why no key can be added on this computer, if so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
}

impl ApiKeyWay {
    /// `None` for a tool that takes no API key.
    pub fn of(tool: &str) -> Option<Self> {
        api_key_accounts::service_for(tool).map(|service| Self {
            service: service.name().to_owned(),
            refusal: api_key_accounts::refusal(tool),
        })
    }
}

/// The vendor's page, for a tool gwt cannot install.
pub(crate) fn install_page(tool: &str) -> Option<&'static str> {
    (tool == "zcode").then_some("https://zcode.z.ai/en/docs/install")
}

/// What the setup says about one tool beside its state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SetupTool {
    pub name: String,
    pub sign_in: SignInWay,
    /// Whether gwt starts Issue work and the Project Manager with it.
    pub runs_work: bool,
    /// Every account signed in to the tool, the one the tool itself uses
    /// first. Empty when nobody is signed in, or one account without a name.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<String>,
    /// How gwt can sign in one more account, for a tool that takes several.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub add_account: Option<AddAccount>,
    /// `None` for a tool that takes no API key, or is not installed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<ApiKeyWay>,
    /// Who bills each use of the sign-in the tool has of its own, when no plan
    /// covers it. The person has not chosen that in gwt, so the setup asks
    /// before it counts the tool (first-run-setup FR-038).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub billed_by: Option<String>,
    /// What installing it from gwt does, while it is not installed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install: Option<InstallPlan>,
    /// The vendor's page, for a tool gwt cannot install.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_page: Option<String>,
}

impl SetupTool {
    fn read(tool: &str, installed: bool) -> Option<Self> {
        let descriptor = gwt_agent::builtin_agent_descriptor_for_command(tool)?;
        let install = install_plan(tool).filter(|_| !installed);
        Some(Self {
            name: descriptor.display_name.to_owned(),
            sign_in: match tool {
                "zcode" => SignInWay::Elsewhere,
                "muse" | "qwen" => SignInWay::InTool,
                _ => SignInWay::Terminal,
            },
            runs_work: crate::pm_registry::pm_agent_is_supported(tool),
            accounts: Vec::new(),
            add_account: None,
            api_key: ApiKeyWay::of(tool).filter(|_| installed),
            billed_by: None,
            install_page: install_page(tool).filter(|_| !installed).map(str::to_owned),
            install,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SetupCheck {
    /// The command of a tool, `github`, `git`, `node`, `docker` or `python`.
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
    /// The versions that would do, when none of them is installed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub versions: Option<String>,
    /// What is installed instead, and why it does not do.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub found: Vec<String>,
    /// `None` for what is not a tool.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<Box<SetupTool>>,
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
            versions: None,
            found: Vec::new(),
            tool: SetupTool::read(id, reason != Some(CheckReason::NotInstalled)).map(Box::new),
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

    fn billed_by(mut self, who: Option<String>) -> Self {
        if let Some(tool) = self.tool.as_mut() {
            tool.billed_by = who;
        }
        self
    }
}

/// Who bills the sign-in that `claude auth status --json` describes, unless a
/// plan covers it.
pub(crate) fn claude_billed_by(answer: &serde_json::Value) -> Option<String> {
    if answer["authMethod"] == "third_party" {
        return Some("Your cloud provider".into());
    }
    answer["apiKeySource"]
        .as_str()
        .and_then(|_| key_service("claude"))
}

/// The company that bills the API keys of `tool`.
fn key_service(tool: &str) -> Option<String> {
    api_key_accounts::service_for(tool).map(|service| service.name().to_owned())
}

/// How a person installs `id` in a terminal. Linux distributions differ, so
/// there GitHub and Git have no one command.
fn install_command(id: &str, os: &str) -> Option<String> {
    let command = match (id, os) {
        ("github", "macos") => "brew install gh",
        ("github", "windows") => "winget install --id GitHub.cli",
        ("git", "macos") => "xcode-select --install",
        ("git", "windows") => "winget install --id Git.Git",
        ("python", os) => return python_install_command(os).map(str::to_owned),
        ("github" | "git", _) => return None,
        (tool, _) => return install_plan(tool).map(|plan| plan.command),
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

/// Remember what the check of GitHub showed about the person's sign-in, so
/// that every page tells the same. A check that could not run shows nothing.
pub fn settle_github_sign_in(checks: &[SetupCheck]) {
    use gwt_core::github_sign_in::{record, SignInProblem};
    let Some(github) = checks.iter().find(|check| check.id == "github") else {
        return;
    };
    let now = match github.reason {
        _ if github.is_ready() => None,
        Some(CheckReason::NotSignedIn) => Some(SignInProblem::SignedOut),
        Some(CheckReason::PermissionNeeded) => Some(SignInProblem::PermissionMissing {
            missing: github.missing.clone(),
        }),
        _ => return,
    };
    record(&gwt_core::github_budget::BudgetLedger::global(), now);
}

/// Whether the setup can go on to the Project Manager and the agents: GitHub,
/// Git and at least one tool that can do the work are ready, and nothing is left
/// to do for gwt's GitHub App (`github_app`). A tool that is only billed by use
/// counts here; the setup screen asks the person about it first.
pub fn can_continue(checks: &[SetupCheck], github_app: bool) -> bool {
    let ready = |id: &str| {
        checks
            .iter()
            .any(|check| check.id == id && check.is_ready())
    };
    github_app
        && ready("github")
        && ready("git")
        && checks
            .iter()
            .any(|check| check.is_ready() && check.tool.as_ref().is_some_and(|tool| tool.runs_work))
}

/// Runs one command for a check. Tests replace it.
pub type Probe = dyn Fn(&str, &[&str]) -> io::Result<SpawnOutput> + Send + Sync;

/// One account gwt has registered.
#[derive(Debug, Clone, Default)]
pub struct KnownAccount {
    pub id: String,
    /// The tool's own sign-in, not one added in gwt.
    pub own: bool,
    pub signed_in: bool,
    /// The name the person gave it.
    pub given_name: Option<String>,
    pub email: Option<String>,
    /// What gwt calls it otherwise.
    pub name: String,
}

impl KnownAccount {
    fn shown(&self) -> String {
        self.given_name
            .as_ref()
            .or(self.email.as_ref())
            .unwrap_or(&self.name)
            .clone()
    }
}

/// What gwt already knows of the tools that have no command for the question.
/// Tests replace it.
pub trait Known: Send + Sync {
    /// Whether the last look for installed tools found `tool`.
    fn installed(&self, tool: &str) -> bool;
    /// The sign-in the tool has saved on this machine, if there is one.
    fn sign_in(&self, tool: &str) -> Option<SignIn>;
    /// The accounts gwt has registered for `tool`, its own sign-in included
    /// when it is one of them.
    fn accounts(&self, tool: &str) -> Vec<KnownAccount>;
    /// The versions of Python found, when the search can use none of them.
    fn python_missing(&self) -> Option<Vec<String>>;
}

/// [`Known`] of this machine.
pub struct ThisMachine {
    /// Ids of the tools found installed.
    pub installed: Vec<String>,
}

impl Known for ThisMachine {
    fn installed(&self, tool: &str) -> bool {
        self.installed
            .iter()
            .any(|id| gwt_agent::resolve_agent_id(id).is_some_and(|agent| agent.command() == tool))
    }

    fn sign_in(&self, tool: &str) -> Option<SignIn> {
        let configured = match tool {
            "hermes" => gwt_skills::hermes_is_configured_global(),
            "opencode" => gwt_skills::opencode_is_configured_global(),
            _ => return account_homes::sign_in_state(tool, None),
        };
        configured.then_some(SignIn { identity: None })
    }

    fn accounts(&self, tool: &str) -> Vec<KnownAccount> {
        // Definitions that cannot be read are reported where they are shown.
        let store = crate::execution_environments::load().unwrap_or_default();
        let mut accounts: Vec<_> = store
            .accounts
            .iter()
            .filter(|account| account.tool == tool)
            .map(|account| {
                let home = account.credential_home.as_deref().map(Path::new);
                let sign_in = home.and_then(|_| account_homes::pool_sign_in(account));
                KnownAccount {
                    id: account.id.clone(),
                    own: home.is_none(),
                    signed_in: sign_in.is_some(),
                    given_name: account.has_given_name().then(|| account.name.clone()),
                    email: sign_in
                        .and_then(|sign_in| sign_in.identity)
                        .or_else(|| account_homes::account_email(tool, home)),
                    name: account.name.clone(),
                }
            })
            .collect();
        // Before anything was registered the tool can be signed in already.
        if !accounts.iter().any(|account| account.own) {
            accounts.push(KnownAccount {
                own: true,
                email: account_homes::account_email(tool, None),
                ..KnownAccount::default()
            });
        }
        accounts
    }

    fn python_missing(&self) -> Option<Vec<String>> {
        project_index_python_missing()
    }
}

/// Check everything at once. One check that fails or runs out of time leaves
/// the others alone. Python, which only the search needs, is named when it is
/// missing and not otherwise (setup-prerequisites-discoverability AC-004).
pub fn run(tools: &[&str], probe: Arc<Probe>, known: Arc<dyn Known>) -> Vec<SetupCheck> {
    let ids: Vec<String> = tools
        .iter()
        .copied()
        .chain(["github", "git", "node", "docker", "python"])
        .map(str::to_owned)
        .collect();
    let running: Vec<_> = ids
        .iter()
        .map(|id| {
            let (id, probe, known) = (id.clone(), Arc::clone(&probe), Arc::clone(&known));
            std::thread::Builder::new()
                .name(format!("setup-check-{id}"))
                .spawn(move || check(&id, probe.as_ref(), known.as_ref()))
        })
        .collect();
    let mut checks: Vec<_> = ids
        .iter()
        .zip(running)
        .map(|(id, handle)| {
            handle
                .ok()
                .and_then(|handle| handle.join().ok())
                .unwrap_or_else(|| SetupCheck::unknown(id, CheckReason::CheckFailed))
        })
        .filter(|check| check.id != "python" || check.state == CheckState::Missing)
        .collect();
    leave_out_commands_that_cannot_run(&mut checks, probe.as_ref());
    checks
}

/// A new Mac has no Homebrew, and a command that fails helps nobody: without
/// it the screen names the maker's own page instead
/// (setup-prerequisites-discoverability FR-002).
fn leave_out_commands_that_cannot_run(checks: &mut [SetupCheck], probe: &Probe) {
    for manager in ["brew", "winget"] {
        let mut using = checks
            .iter_mut()
            .filter(|check| {
                let command = check.install_command.as_deref();
                command.and_then(|command| command.split(' ').next()) == Some(manager)
            })
            .peekable();
        if using.peek().is_some()
            && matches!(probe(manager, &["--version"]), Err(error) if error.kind() == io::ErrorKind::NotFound)
        {
            using.for_each(|check| check.install_command = None);
        }
    }
}

fn check(id: &str, probe: &Probe, known: &dyn Known) -> SetupCheck {
    match id {
        "github" => check_github(probe),
        "git" => check_git(probe),
        // Some tools and some projects need them; neither holds up the setup.
        "node" | "docker" => match probe(id, &["--version"]) {
            Ok(output) if output.success() => SetupCheck::ready(id),
            Ok(_) => SetupCheck::unknown(id, CheckReason::CheckFailed),
            Err(error) => not_run(id, &error),
        },
        "python" => match known.python_missing() {
            None => SetupCheck::ready(id),
            Some(found) => SetupCheck {
                versions: Some(SUPPORTED_PYTHON_VERSIONS.to_owned()),
                found,
                ..SetupCheck::missing(id, CheckReason::NotInstalled)
            },
        },
        tool => with_accounts(check_tool(tool, probe, known), known),
    }
}

/// Adds the accounts added in gwt. One of them is enough to use the tool, also
/// when the tool's own sign-in is missing.
fn with_accounts(mut check: SetupCheck, known: &dyn Known) -> SetupCheck {
    let installed = check.reason != Some(CheckReason::NotInstalled);
    let Some(tool) = check.tool.as_mut().filter(|_| installed) else {
        return check;
    };
    let (own, added): (Vec<_>, Vec<_>) = known
        .accounts(&check.id)
        .into_iter()
        .partition(|account| account.own);
    tool.accounts = added
        .iter()
        .filter(|added| added.signed_in)
        .map(KnownAccount::shown)
        .collect();
    if check.state == CheckState::Ready {
        let own = own.into_iter().next().unwrap_or_default();
        // The tool's own answer is newer than what its files say.
        let own = own
            .given_name
            .or_else(|| check.account.clone())
            .or(own.email);
        // A sign-in without a name needs one only beside others.
        let own = own.or_else(|| (!tool.accounts.is_empty()).then(|| tool.name.clone()));
        tool.accounts.splice(0..0, own);
    }
    if check.reason == Some(CheckReason::NotSignedIn) && !tool.accounts.is_empty() {
        check.state = CheckState::Ready;
        check.reason = None;
    }
    // Copilot takes a token instead of a sign-in, which this screen has no
    // field for.
    if check.state == CheckState::Ready
        && check.id != "gh"
        && !crate::execution_environments::keeps_one_account(&check.id)
        && account_homes::pool_login_tool_refusal(&check.id).is_none()
    {
        tool.add_account = Some(
            added
                .into_iter()
                .find(|added| !added.signed_in)
                .map_or(AddAccount::New, |added| AddAccount::Unfinished(added.id)),
        );
    }
    check
}

/// The result for a command that did not run to its end.
fn not_run(id: &str, error: &io::Error) -> SetupCheck {
    match error.kind() {
        io::ErrorKind::NotFound => SetupCheck::missing(id, CheckReason::NotInstalled),
        io::ErrorKind::TimedOut => SetupCheck::unknown(id, CheckReason::TimedOut),
        _ => SetupCheck::unknown(id, CheckReason::CheckFailed),
    }
}

fn check_tool(tool: &str, probe: &Probe, known: &dyn Known) -> SetupCheck {
    let present = match tool {
        // Its desktop app puts a command of the same name on PATH, and that
        // one opens a window.
        "zcode" => known
            .installed(tool)
            .then_some(())
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound)),
        // `gh copilot` downloads the tool when it is missing, so ask the tool.
        "gh" => match probe("copilot", &["--version"]) {
            Err(error) if error.kind() == io::ErrorKind::NotFound && known.installed(tool) => {
                Ok(())
            }
            answer => answer.map(drop),
        },
        _ => probe(tool, &["--version"]).map(drop),
    };
    if let Err(error) = present {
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
                        account: answer
                            .as_ref()
                            .and_then(|body| body["email"].as_str().map(str::to_owned)),
                        ..SetupCheck::ready(tool)
                    }
                    .billed_by(answer.as_ref().and_then(claude_billed_by)),
                    Some(false) => SetupCheck::missing(tool, CheckReason::NotSignedIn),
                    None => SetupCheck::unknown(tool, CheckReason::CheckFailed),
                }
            }
        },
        "codex" => match probe(tool, &["login", "status"]) {
            Err(error) => not_run(tool, &error),
            Ok(output) => {
                let said = format!("{}\n{}", output.stdout, output.stderr).to_lowercase();
                if output.success() {
                    let by_key = said.contains("using an api key");
                    SetupCheck::ready(tool).billed_by(key_service(tool).filter(|_| by_key))
                } else if said.contains("not logged in") {
                    SetupCheck::missing(tool, CheckReason::NotSignedIn)
                } else {
                    SetupCheck::unknown(tool, CheckReason::CheckFailed)
                }
            }
        },
        // Both document what each exit code means.
        "agy" => by_exit_code(tool, probe(tool, &["login", "--status"]), &[0]),
        "openclaw" => by_exit_code(tool, probe(tool, &["models", "status", "--check"]), &[0, 2]),
        // These keep a sign-in where gwt can see whether there is one.
        "grok" | "hermes" | "opencode" => match known.sign_in(tool) {
            Some(sign_in) => signed_in(tool, sign_in),
            None => SetupCheck::missing(tool, CheckReason::NotSignedIn),
        },
        // Copilot names who is signed in, and says nothing when it cannot.
        "gh" => known.sign_in(tool).map_or_else(
            || SetupCheck::unknown(tool, CheckReason::CheckFailed),
            |sign_in| signed_in(tool, sign_in),
        ),
        _ => SetupCheck::unknown(tool, CheckReason::NoAnswer),
    }
}

fn signed_in(tool: &str, sign_in: SignIn) -> SetupCheck {
    SetupCheck {
        account: sign_in.identity,
        ..SetupCheck::ready(tool)
    }
}

/// A status command that exits with one of `ready`, or with 1 when nobody is
/// signed in.
fn by_exit_code(tool: &str, answer: io::Result<SpawnOutput>, ready: &[i32]) -> SetupCheck {
    match answer {
        Err(error) => not_run(tool, &error),
        Ok(output) => match output.exit_code {
            Some(code) if ready.contains(&code) => SetupCheck::ready(tool),
            Some(1) => SetupCheck::missing(tool, CheckReason::NotSignedIn),
            _ => SetupCheck::unknown(tool, CheckReason::CheckFailed),
        },
    }
}

/// The command that opens the sign-in of `tool`, as its vendor documents it.
/// A tool without one is started, and asks on its first start.
pub fn tool_sign_in(tool: &str) -> Result<AccountLogin, String> {
    let (program, args): (&str, &[&str]) = match tool {
        "claude" | "codex" | "grok" | "agy" => {
            return account_homes::own_login_command(tool).map_err(|error| error.to_string())
        }
        "gh" => ("copilot", &["login"]),
        "openclaw" => ("openclaw", &["onboard"]),
        "hermes" | "opencode" => {
            let descriptor = gwt_agent::builtin_agent_descriptor_for_command(tool)
                .ok_or("Choose a supported tool.")?;
            (descriptor.command, descriptor.setup_args)
        }
        "muse" | "qwen" => (tool, &[]),
        _ => return Err("Sign in to this tool from its own app or command line.".into()),
    };
    Ok(AccountLogin {
        program: program.to_owned(),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        env: Default::default(),
        remove_env: Vec::new(),
    })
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
        gwt_core::github_sign_in::NEEDED_SCOPES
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
    match probe("git", &["--version"]) {
        Err(error) => return not_run(id, &error),
        Ok(output) if !output.success() => {
            // A new Mac has a stand-in of that name, which only offers to
            // install the developer tools.
            let said = format!("{}\n{}", output.stdout, output.stderr).to_lowercase();
            return if said.contains("no developer tools were found")
                || said.contains("invalid active developer path")
            {
                SetupCheck::missing(id, CheckReason::NotInstalled)
            } else {
                SetupCheck::unknown(id, CheckReason::CheckFailed)
            };
        }
        Ok(_) => {}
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
    host_probe_within(config_path, cwd, CHECK_TIMEOUT)
}

/// [`host_probe`] for commands that may take longer than a check.
pub fn host_probe_within(
    config_path: &Path,
    cwd: &Path,
    timeout: std::time::Duration,
) -> Result<Arc<Probe>, String> {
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
            Instant::now() + timeout,
        )
    }))
}

#[cfg(test)]
#[path = "setup_checks/tests.rs"]
mod tests;
