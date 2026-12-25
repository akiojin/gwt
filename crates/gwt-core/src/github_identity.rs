//! Which GitHub account this process writes with.
//!
//! Normally that is the person's signed-in `gh`, and nothing here acts. In a
//! project that writes with gwt's own GitHub App
//! (the spec github-identity-separation), `gwtd` installs a source, and
//! every `gh` it starts — the `gh auth token` of the HTTP client included —
//! gets that App's short-lived token. A token that cannot be had stops the
//! call; the person's login never takes its place (FR-013).

use std::{
    cell::RefCell,
    path::Path,
    sync::{Arc, OnceLock},
};

/// A short-lived token. It is not `Debug`, so it cannot reach a log.
pub struct GitHubCredential {
    pub token: String,
}

/// One `gh` call that is about to start.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitHubCall {
    /// The repository the call names, as `owner/name`. `None` means the one
    /// of the working directory.
    pub repository: Option<String>,
    /// Reads what GitHub shows only to an owner. The App may not have that
    /// right (FR-016), so the person's login reads it.
    pub reads_as_owner: bool,
}

impl GitHubCall {
    pub fn new(args: &[String]) -> Self {
        Self {
            repository: named_repository(args),
            reads_as_owner: reads_branch_protection(args),
        }
    }
}

/// `gh api repos/…/branches/…/protection`, as a plain read.
fn reads_branch_protection(args: &[String]) -> bool {
    let writes = |arg: &str| {
        [
            "-X",
            "--method",
            "-f",
            "-F",
            "--field",
            "--raw-field",
            "--input",
        ]
        .iter()
        .any(|flag| arg.starts_with(flag))
    };
    args.first().is_some_and(|verb| verb == "api")
        && !args.iter().any(|arg| writes(arg))
        && args
            .iter()
            .any(|arg| arg.contains("/branches/") && arg.contains("/protection"))
}

pub trait GitHubIdentity: Send + Sync {
    /// The account whose API budget the calls use. `None` is the person's.
    fn account(&self) -> Option<String>;

    /// The token for `call`. `Ok(None)` leaves the person's login in place.
    fn credential(&self, call: &GitHubCall) -> Result<Option<GitHubCredential>, String>;

    /// The variables that make a `git push` from `directory` use the same
    /// identity. Empty leaves git as the person set it up.
    fn git_environment(&self, directory: &Path) -> Result<Vec<(String, String)>, String> {
        let _ = directory;
        Ok(Vec::new())
    }
}

static INSTALLED: OnceLock<Arc<dyn GitHubIdentity>> = OnceLock::new();

thread_local! {
    static SCOPED: RefCell<Option<Arc<dyn GitHubIdentity>>> = const { RefCell::new(None) };
}

/// Set the identity of this process. Only `gwtd` does, once, when it starts.
pub fn install(identity: Arc<dyn GitHubIdentity>) {
    let _ = INSTALLED.set(identity);
}

/// The identity in force on this thread.
pub fn current() -> Option<Arc<dyn GitHubIdentity>> {
    SCOPED
        .with(|scoped| scoped.borrow().clone())
        .or_else(|| INSTALLED.get().cloned())
}

/// Whether this process writes with gwt's own App here.
pub fn writes_with_app() -> bool {
    current().is_some_and(|identity| identity.account().is_some())
}

/// Use `identity` on this thread while `run` runs.
pub fn with_identity<T>(identity: Arc<dyn GitHubIdentity>, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<Arc<dyn GitHubIdentity>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            SCOPED.with(|scoped| *scoped.borrow_mut() = self.0.take());
        }
    }
    let _restore = Restore(SCOPED.with(|scoped| scoped.borrow_mut().replace(identity)));
    run()
}

/// The variables `gh` reads a github.com token from.
pub const TOKEN_VARIABLES: [&str; 2] = ["GH_TOKEN", "GITHUB_TOKEN"];

/// Stands in those variables for an agent of a project that uses the App.
/// GitHub refuses it, so a `gh` started past gwt cannot use the person's
/// login. `gwtd` drops it when it starts.
pub const SEAT_TOKEN: &str = "use-gwt-for-github";

/// Give a `gh` command that is built by hand the identity in force.
pub fn apply(command: &mut std::process::Command, args: &[&str]) -> Result<(), String> {
    let Some(identity) = current() else {
        return Ok(());
    };
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let call = GitHubCall::new(&args);
    if call.reads_as_owner {
        return Ok(());
    }
    if let Some(credential) = identity.credential(&call)? {
        for name in TOKEN_VARIABLES {
            command.env_remove(name);
        }
        command.env(TOKEN_VARIABLES[0], credential.token);
    }
    Ok(())
}

/// The variables for a `git` command that gwt itself starts in `directory`.
/// Only a push needs an identity.
pub fn git_push_environment(
    args: &[&str],
    directory: Option<&Path>,
) -> std::io::Result<Vec<(String, String)>> {
    // `git -c name=value push` is a push too.
    let mut verb = args.iter();
    let verb = loop {
        match verb.next() {
            Some(&"-c") => drop(verb.next()),
            other => break other,
        }
    };
    match (verb, directory, current()) {
        (Some(&"push"), Some(directory), Some(identity)) => identity
            .git_environment(directory)
            .map_err(std::io::Error::other),
        _ => Ok(Vec::new()),
    }
}

/// The directory of this identity's part of the API budget below `base`.
pub fn budget_dir(base: &Path) -> std::path::PathBuf {
    match current().and_then(|identity| identity.account()) {
        Some(account) => base.join(account),
        None => base.to_path_buf(),
    }
}

/// The part of the App's record (`gwt::github_apps`) that says who wrote.
#[derive(Default, serde::Deserialize)]
struct OwnApps {
    #[serde(default)]
    apps: Vec<OwnApp>,
    #[serde(default)]
    written_by_removed_apps: std::collections::BTreeMap<String, std::collections::BTreeSet<u64>>,
}

#[derive(serde::Deserialize)]
struct OwnApp {
    #[serde(default)]
    app: Option<OwnAppName>,
    /// Set once GitHub itself answered as this App.
    #[serde(default)]
    bot_user_id: Option<u64>,
}

#[derive(serde::Deserialize)]
struct OwnAppName {
    slug: String,
}

/// An unreadable record names nobody.
fn own_apps() -> OwnApps {
    std::fs::read(crate::paths::gwt_home().join("machine-state/github-apps.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Whether gwt set up any App on this computer.
pub fn has_own_apps() -> bool {
    !own_apps().apps.is_empty()
}

/// Whether `login` is an App that gwt set up on this computer (FR-021), in
/// the spelling only GitHub gives a bot: `name[bot]`, or `app/name` from `gh`.
/// A person's account can be called `name`, but never either of these, and an
/// App writes only where the owner installed it.
pub fn is_own_app(login: &str) -> bool {
    let Some(slug) = login
        .strip_suffix("[bot]")
        .or_else(|| login.strip_prefix("app/"))
    else {
        return false;
    };
    own_apps().apps.iter().any(|record| {
        record.bot_user_id.is_some()
            && record
                .app
                .as_ref()
                .is_some_and(|app| app.slug.eq_ignore_ascii_case(slug))
    })
}

/// Whether `number` in `repository` was written by an App that gwt removed
/// (FR-047). GitHub no longer names the author then, so the caller asks this
/// only for an author that is missing or `ghost`.
pub fn is_from_removed_app(repository: &str, number: u64) -> bool {
    own_apps()
        .written_by_removed_apps
        .iter()
        .any(|(noted, numbers)| noted.eq_ignore_ascii_case(repository) && numbers.contains(&number))
}

/// The repository a `gh` command names: `--repo owner/name`, or the path of
/// `gh api repos/owner/name/…`.
fn named_repository(args: &[String]) -> Option<String> {
    let mut rest = args.iter().map(String::as_str);
    let api = args.first().is_some_and(|verb| verb == "api");
    while let Some(arg) = rest.next() {
        let named = match arg {
            // `gh api` has no --repo; there `-R` cannot appear.
            "-R" | "--repo" if !api => rest.next(),
            _ if !api => arg.strip_prefix("--repo="),
            _ => arg
                .trim_start_matches("https://api.github.com")
                .trim_start_matches('/')
                .strip_prefix("repos/"),
        };
        if let Some(repository) = named.and_then(owner_and_name) {
            return Some(repository);
        }
    }
    None
}

/// `owner/name` from `[host/]owner/name` or a longer path that starts with it.
fn owner_and_name(value: &str) -> Option<String> {
    let value = value.strip_prefix("github.com/").unwrap_or(value);
    let mut parts = value.split(['/', '?']);
    let (owner, name) = (parts.next()?, parts.next()?);
    // `gh api` fills placeholders from the working directory.
    let placeholder = |part: &str| part.is_empty() || part.starts_with(['{', ':']);
    (!placeholder(owner) && !placeholder(name)).then(|| format!("{owner}/{name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(args: &[&str]) -> Option<String> {
        GitHubCall::new(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>()).repository
    }

    #[test]
    fn only_a_push_gets_the_identity() {
        struct Pushes;
        impl GitHubIdentity for Pushes {
            fn account(&self) -> Option<String> {
                None
            }
            fn credential(&self, _: &GitHubCall) -> Result<Option<GitHubCredential>, String> {
                Ok(None)
            }
            fn git_environment(&self, directory: &Path) -> Result<Vec<(String, String)>, String> {
                Ok(vec![("FOR".into(), directory.display().to_string())])
            }
        }
        let environment = |args: &[&str]| {
            git_push_environment(args, Some(Path::new("here")))
                .unwrap()
                .len()
        };
        assert_eq!(environment(&["push", "origin", "x"]), 0);
        with_identity(Arc::new(Pushes), || {
            assert_eq!(environment(&["push", "origin", "x"]), 1);
            assert_eq!(environment(&["-c", "a=b", "push", "origin", "x"]), 1);
            assert_eq!(environment(&["fetch", "origin", "push"]), 0);
        });
    }

    #[test]
    fn only_a_plain_read_of_the_protection_uses_the_login() {
        let as_owner = |args: &[&str]| {
            GitHubCall::new(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>())
                .reads_as_owner
        };
        let path = "repos/o/r/branches/main/protection";
        assert!(as_owner(&["api", "-H", "Accept: x", path]));
        assert!(!as_owner(&["api", "-X", "PUT", path]));
        assert!(!as_owner(&["api", path, "--input", "-"]));
        assert!(!as_owner(&["api", path, "--field=a=b"]));
        assert!(!as_owner(&["api", "repos/o/r/branches/main"]));
        assert!(!as_owner(&["pr", "view", path]));
    }

    #[test]
    fn a_call_names_its_repository_in_the_flag_or_the_path() {
        for (args, expected) in [
            (&["pr", "view", "1"][..], None),
            (&["pr", "view", "--repo", "o/r"][..], Some("o/r")),
            (&["issue", "list", "-R", "github.com/o/r"][..], Some("o/r")),
            (&["issue", "list", "--repo=o/r"][..], Some("o/r")),
            (&["api", "repos/o/r/issues?per_page=1"][..], Some("o/r")),
            (&["api", "-X", "POST", "/repos/o/r"][..], Some("o/r")),
            (&["api", "repos/{owner}/{repo}/pulls"][..], None),
            (&["api", "graphql", "-f", "query={}"][..], None),
            (&["auth", "token"][..], None),
        ] {
            assert_eq!(named(args).as_deref(), expected, "{args:?}");
        }
    }

    #[cfg(unix)]
    struct Agent(Result<&'static str, &'static str>);

    #[cfg(unix)]
    impl GitHubIdentity for Agent {
        fn account(&self) -> Option<String> {
            Some("app-7".into())
        }

        fn credential(&self, call: &GitHubCall) -> Result<Option<GitHubCredential>, String> {
            if call.repository.as_deref() == Some("else/where") {
                return Ok(None);
            }
            self.0
                .map(|token| {
                    Some(GitHubCredential {
                        token: token.into(),
                    })
                })
                .map_err(str::to_string)
        }
    }

    /// github-identity-separation AC-005, FR-013, FR-025: the call runs with
    /// the App's token and counts on its budget, or it does not run at all.
    #[cfg(unix)]
    #[test]
    fn a_call_runs_with_the_token_or_not_at_all() {
        use crate::process_console::{
            spawn_logged_blocking, ProcessConsoleHub, ProcessKind, SpawnOptions,
        };

        let home = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(home.path());
        let _login = crate::test_support::ScopedEnvOverride::set("GH_TOKEN", "own");
        let _other = crate::test_support::ScopedEnvOverride::set("GITHUB_TOKEN", "own");
        let ran = home.path().join("ran");
        let run = |options: SpawnOptions| {
            let script = format!(
                "touch '{}'; printf %s \"$GH_TOKEN/$GITHUB_TOKEN\"",
                ran.display()
            );
            spawn_logged_blocking(
                &ProcessConsoleHub::new(),
                ProcessKind::Gh,
                "sh",
                &["-c", &script],
                options.forward_output(false),
            )
            .map(|output| output.stdout)
        };
        let options = || SpawnOptions::new("gh test");
        assert_eq!(run(options()).unwrap(), "own/own");

        with_identity(Arc::new(Agent(Ok("app"))), || {
            assert_eq!(run(options()).unwrap(), "app/");
            assert_eq!(
                run(options().github_repository("else/where")).unwrap(),
                "own/own"
            );
            assert!(crate::github_budget::BudgetLedger::global()
                .dir()
                .ends_with("app-7"));
        });

        std::fs::remove_file(&ran).unwrap();
        let refusal = with_identity(Arc::new(Agent(Err("no token"))), || run(options()));
        assert!(refusal.unwrap_err().to_string().contains("no token"));
        assert!(!ran.exists(), "nothing ran");
    }

    /// FR-021, FR-047, AC-007: only the bot spelling of a recorded App is
    /// trusted, and a removed App's Issue by its number alone.
    #[test]
    fn only_recorded_apps_are_own() {
        let home = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(home.path());
        assert!(!is_own_app("sage-gwt[bot]"));
        let record = crate::paths::gwt_home().join("machine-state/github-apps.json");
        std::fs::create_dir_all(record.parent().unwrap()).unwrap();
        std::fs::write(
            &record,
            r#"{"schema_version":1,"apps":[
                {"record_id":"1","app":{"app_id":7,"slug":"sage-gwt"},"bot_user_id":4242},
                {"record_id":"2","app":{"app_id":8,"slug":"unchecked"}},
                {"record_id":"3"}],
               "written_by_removed_apps":{"octo/tool":[12]}}"#,
        )
        .unwrap();
        for (login, own) in [
            ("sage-gwt[bot]", true),
            ("Sage-GWT[bot]", true),
            ("app/sage-gwt", true),
            ("sage-gwt", false),
            ("sage-gwt2[bot]", false),
            ("unchecked[bot]", false),
            ("dependabot[bot]", false),
            ("", false),
        ] {
            assert_eq!(is_own_app(login), own, "{login}");
        }
        assert!(is_from_removed_app("Octo/Tool", 12));
        assert!(!is_from_removed_app("octo/tool", 13));
        assert!(!is_from_removed_app("octo/other", 12));
    }
}
