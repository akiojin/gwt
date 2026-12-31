//! Launch environment composition for host and container agent processes.

use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
};

use crate::{
    model_connection::MODEL_KEY_ENV,
    session::{
        GWT_BIN_PATH_ENV, GWT_CONTINUE_WORK_READY_NONCE_ENV, GWT_HOOK_FORWARD_TOKEN_ENV,
        GWT_HOOK_FORWARD_URL_ENV, GWT_PANE_WS_URL_ENV, GWT_SESSION_ID_ENV,
        GWT_SESSION_RUNTIME_PATH_ENV,
    },
    types::LaunchRuntimeTarget,
};

const GWT_PROJECT_ROOT_ENV: &str = "GWT_PROJECT_ROOT";
const GWT_REPO_HASH_ENV: &str = "GWT_REPO_HASH";
const GWT_WORKTREE_HASH_ENV: &str = "GWT_WORKTREE_HASH";
const CODEX_THREAD_ID_ENV: &str = "CODEX_THREAD_ID";
const INHERITED_TERMINAL_COLOR_SUPPRESSOR_ENV_KEYS: &[&str] = &["NO_COLOR"];
const CLAUDE_CODE_SESSION_ID_ENV: &str = "CLAUDE_CODE_SESSION_ID";
const INHERITED_LAUNCH_ENV_KEYS: &[&str] = &[
    // Independent agents must not inherit Claude's parent-session identity or
    // child marker, which can disable their own transcript persistence.
    "CLAUDECODE",
    "CLAUDE_CODE_CHILD_SESSION",
    CLAUDE_CODE_SESSION_ID_ENV,
    "CLAUDE_CODE_SESSION_ATTENDED",
    CODEX_THREAD_ID_ENV,
    "GWT_AGENT_MEMBER_ID",
    "GWT_AGENT_RESERVATION_ID",
    "GWT_AGENT_NAME",
    GWT_BIN_PATH_ENV,
    GWT_CONTINUE_WORK_READY_NONCE_ENV,
    GWT_HOOK_FORWARD_TOKEN_ENV,
    GWT_HOOK_FORWARD_URL_ENV,
    GWT_PANE_WS_URL_ENV,
    GWT_PROJECT_ROOT_ENV,
    GWT_REPO_HASH_ENV,
    GWT_SESSION_ID_ENV,
    GWT_SESSION_RUNTIME_PATH_ENV,
    GWT_WORKTREE_HASH_ENV,
    // The key of the parent's account.
    MODEL_KEY_ENV,
];
/// What gwt may have set for the parent agent's account. The person can set
/// the same names, so they only go when gwt was started inside an agent.
const PARENT_ACCOUNT_ENV_KEYS: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_BASE_URL",
    "COPILOT_GITHUB_TOKEN",
    "OPENAI_API_KEY",
    "OPENAI_BASE_URL",
];

/// The ID an agent CLI gives its own conversation, as the commands it runs see
/// it. Its hooks carry the same ID, so what a command recorded can be told
/// apart by conversation without a gwt session or a process proof.
///
/// A CLI started inside another one sees both; the ID of Codex is the inner
/// one then, because Claude Code sets its own for every command it runs.
#[must_use]
pub fn ambient_conversation_id() -> Option<String> {
    [CODEX_THREAD_ID_ENV, CLAUDE_CODE_SESSION_ID_ENV]
        .into_iter()
        .filter_map(|name| gwt_core::env::var(name).ok())
        .map(|id| id.trim().to_owned())
        .find(|id| !id.is_empty())
}

/// Return the current host process environment with GUI-launch PATH gaps filled.
pub fn host_process_env() -> HashMap<String, String> {
    hydrate_host_base_env(process_env_lossy())
}

fn process_env_lossy() -> impl Iterator<Item = (String, String)> {
    gwt_core::env::vars_os().into_iter().map(|(key, value)| {
        (
            key.to_string_lossy().into_owned(),
            value.to_string_lossy().into_owned(),
        )
    })
}

/// Fill common GUI-launch PATH gaps in a host base environment.
pub(crate) fn hydrate_host_base_env<I>(base_env: I) -> HashMap<String, String>
where
    I: IntoIterator<Item = (String, String)>,
{
    let mut env: HashMap<String, String> = base_env.into_iter().collect();
    normalize_windows_path_key(&mut env);
    remove_inherited_launch_env(&mut env);
    hydrate_host_path(&mut env);
    env
}

/// Compute the hydrated `PATH` for the given base environment.
///
/// On non-Windows the result includes macOS `/usr/libexec/path_helper` output
/// and `~/.bun/bin`, `~/.local/bin`, `~/.cargo/bin`, `~/.grok/bin` if they exist.
/// On Windows it includes those too, and what the person's own `Path` setting
/// holds by now: an installer adds its folder there after gwt has started. Returns
/// `None` only when no PATH entries can be derived (input had no PATH and
/// hydration found no fallbacks).
pub fn compute_hydrated_path<I>(base_env: I) -> Option<String>
where
    I: IntoIterator<Item = (String, String)>,
{
    let mut env: HashMap<String, String> = base_env.into_iter().collect();
    normalize_windows_path_key(&mut env);
    hydrate_host_path(&mut env);
    env.get("PATH").cloned()
}

/// Apply host PATH hydration to the running process's `std::env`.
///
/// MUST be called from `main` BEFORE any thread is spawned and before any
/// other env mutation. macOS GUI launches via launchd inherit the minimal
/// `/usr/bin:/bin:/usr/sbin:/sbin` PATH which omits `/usr/local/bin` and
/// `/opt/homebrew/bin`; without this hydration, child processes spawned by
/// the app cannot resolve `docker`, `gh`, `claude`, `codex`, `bunx`, or `npx`
/// that live in those directories.
///
/// Idempotent: re-running on an already-hydrated PATH yields the same value
/// because `push_unique_path` deduplicates entries.
///
/// Reads the current process env via `vars_os` (not `vars`) and lossily
/// decodes non-Unicode entries so a single value does not panic startup. Skips
/// writing to `std::env` if the computed PATH is empty so we never blank a
/// usable PATH.
pub fn apply_host_path_hydration_to_std_env() {
    apply_host_path_hydration(process_env_lossy(), |hydrated| {
        std::env::set_var("PATH", hydrated);
    });
}

fn apply_host_path_hydration<I, F>(base_env: I, mut apply_path: F)
where
    I: IntoIterator<Item = (String, String)>,
    F: FnMut(&str),
{
    let base_env = base_env.into_iter().collect::<Vec<_>>();
    let before = base_env
        .iter()
        .find_map(|(key, value)| key.eq_ignore_ascii_case("PATH").then_some(value.clone()))
        .unwrap_or_default();
    let before_count = std::env::split_paths(&before).count();
    let home = base_env
        .iter()
        .find_map(|(key, value)| key.eq_ignore_ascii_case("HOME").then_some(value.clone()))
        .unwrap_or_default();
    let Some(hydrated) = compute_hydrated_path(base_env).filter(|hydrated| !hydrated.is_empty())
    else {
        tracing::info!(
            target: "gwt::launch::startup",
            stage = "path_hydration",
            outcome = "skipped",
            reason = "no_hydrated_path",
            path_before = %before,
            path_entry_count_before = before_count,
            home = %home,
            "host PATH hydration skipped"
        );
        return;
    };
    let after_count = std::env::split_paths(&hydrated).count();
    let added = after_count.saturating_sub(before_count);
    apply_path(&hydrated);
    tracing::info!(
        target: "gwt::launch::startup",
        stage = "path_hydration",
        outcome = "applied",
        path_before = %before,
        path_after = %hydrated,
        path_entry_count_before = before_count,
        path_entry_count_after = after_count,
        path_entries_added = added,
        home = %home,
        "host PATH hydration applied"
    );
}

/// Non-secret origin of the environment value selecting Codex authentication state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CodexAuthRootOrigin {
    Host,
    Profile,
    CallerEnv,
}

/// Launch-time path proof. No authentication-file contents are persisted.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CodexAuthRoot {
    pub path: PathBuf,
    pub origin: CodexAuthRootOrigin,
}

// Match the final child's case semantics, and reject ambiguous Windows variants.
fn env_value<'a>(env: &'a HashMap<String, String>, key: &str) -> Result<Option<&'a str>, ()> {
    let mut matches = env.iter().filter(|(candidate, _)| {
        if cfg!(windows) {
            candidate.eq_ignore_ascii_case(key)
        } else {
            candidate.as_str() == key
        }
    });
    let value = matches.next().map(|(_, value)| value.as_str());
    if matches.next().is_some() {
        return Err(());
    }
    Ok(value)
}

/// Resolve only supported Host authentication roots. Failure leaves reset disabled,
/// without preventing the original agent from launching.
pub(crate) fn codex_auth_root_path(
    config: &crate::LaunchConfig,
    cwd: &Path,
) -> Option<(PathBuf, &'static str)> {
    if config.agent_id != crate::AgentId::Codex
        || config.runtime_target != LaunchRuntimeTarget::Host
    {
        return None;
    }
    for key in [
        "OPENAI_API_KEY",
        "CODEX_API_KEY",
        "OPENAI_BASE_URL",
        "CODEX_API_BASE_URL",
        "OPENAI_ORG_ID",
        "OPENAI_ORGANIZATION",
        "OPENAI_PROJECT_ID",
        "CHATGPT_BASE_URL",
    ] {
        if env_value(&config.env_vars, key)
            .ok()?
            .is_some_and(|value| !value.is_empty())
        {
            return None;
        }
    }
    if codex_auth_args_override(&config.args) {
        return None;
    }
    let (path, key) = match env_value(&config.env_vars, "CODEX_HOME")
        .ok()?
        .filter(|value| !value.is_empty())
    {
        Some(value) => {
            let path = Path::new(value);
            (
                if path.is_absolute() {
                    path.to_path_buf()
                } else {
                    cwd.join(path)
                },
                "CODEX_HOME",
            )
        }
        None => {
            // Windows Codex uses an OS known-folder home, not HOME/USERPROFILE.
            // Until that identity is available here, require explicit CODEX_HOME.
            if cfg!(windows) {
                return None;
            }
            let home = Path::new(env_value(&config.env_vars, "HOME").ok()??);
            if !home.is_absolute() {
                return None;
            }
            (home.join(".codex"), "HOME")
        }
    };
    let path = dunce::canonicalize(path).ok()?;
    path.is_dir().then_some((path, key))
}

fn codex_auth_args_override(args: &[String]) -> bool {
    args.iter().enumerate().any(|(index, arg)| {
        if arg == "--oss"
            || arg == "--local-provider"
            || arg.starts_with("--local-provider=")
            || arg == "--profile"
            || arg.starts_with("--profile=")
            || arg == "-p"
            || (arg.starts_with("-p") && !arg.starts_with("--"))
        {
            return true;
        }
        let value = if arg == "-c" || arg == "--config" {
            match args.get(index + 1) {
                Some(value) => Some(value.as_str()),
                None => return true,
            }
        } else {
            arg.strip_prefix("--config=")
                .or_else(|| arg.strip_prefix("-c").filter(|value| !value.is_empty()))
        };
        value.is_some_and(|value| {
            let key = value.split('=').next().unwrap_or_default().trim();
            // Parse only the TOML key, never the supplied value. This also handles
            // quoted/dotted keys without allowing auth overrides through aliases.
            let Ok(parsed) = toml::from_str::<toml::Value>(&format!("{key} = true")) else {
                return true;
            };
            [
                "auth",
                "codex_home",
                "model_provider",
                "model_providers",
                "forced_login_method",
                "forced_chatgpt_workspace_id",
                "cli_auth_credentials_store",
                "chatgpt_base_url",
            ]
            .iter()
            .any(|key| parsed.get(key).is_some())
        })
    })
}

/// Effective environment assembled from the active profile and launch context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchEnvironment {
    base_env: HashMap<String, String>,
    profile_env: HashMap<String, String>,
    remove_env: Vec<String>,
    override_env: HashMap<String, String>,
}

impl LaunchEnvironment {
    /// Build an empty launch environment. This is useful for applying only
    /// launch-derived overrides such as `GWT_PROJECT_ROOT`.
    pub fn empty() -> Self {
        Self {
            base_env: HashMap::new(),
            profile_env: HashMap::new(),
            remove_env: Vec::new(),
            override_env: HashMap::new(),
        }
    }

    /// Build from a host base environment and install terminal defaults.
    pub fn from_base_env<I>(base_env: I) -> Self
    where
        I: IntoIterator<Item = (String, String)>,
    {
        let mut env: HashMap<String, String> = base_env.into_iter().collect();
        let remove_env = inherited_launch_scope_remove_env();
        normalize_windows_path_key(&mut env);
        for key in &remove_env {
            remove_env_key(&mut env, key);
        }
        apply_required_terminal_defaults(&mut env);
        Self {
            base_env: env,
            profile_env: HashMap::new(),
            remove_env,
            override_env: HashMap::new(),
        }
    }

    /// Build from the active profile. Host launches inherit the current OS
    /// environment; Docker launches start from an empty base.
    pub fn from_active_profile(
        config_path: &Path,
        runtime_target: LaunchRuntimeTarget,
    ) -> Result<Self, String> {
        match runtime_target {
            LaunchRuntimeTarget::Host => Self::on_host(config_path, None, host_process_env()),
            LaunchRuntimeTarget::Docker => Self::from_active_profile_with_base(
                config_path,
                std::iter::empty::<(String, String)>(),
            ),
        }
    }

    /// Build from the active profile using an explicit host base environment.
    pub fn from_active_profile_with_base<I>(config_path: &Path, base_env: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = (String, String)>,
    {
        Self::from_environment_profile_with_base(config_path, None, base_env)
    }

    pub fn for_project(
        config_path: &Path,
        project_root: &Path,
        runtime_target: LaunchRuntimeTarget,
    ) -> Result<Self, String> {
        let key = gwt_core::paths::project_scope_hash(project_root).to_string();
        match runtime_target {
            LaunchRuntimeTarget::Host => Self::on_host(config_path, Some(&key), host_process_env()),
            LaunchRuntimeTarget::Docker => {
                Self::from_environment_profile_with_base(config_path, Some(&key), HashMap::new())
            }
        }
    }

    /// The environment of what gwt starts on this computer: the versions it
    /// keeps of the tools come before the installed ones (tools-and-accounts
    /// FR-040). A container has tools of its own.
    fn on_host<I>(config_path: &Path, project: Option<&str>, base_env: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = (String, String)>,
    {
        let mut environment =
            Self::from_environment_profile_with_base(config_path, project, base_env)?;
        if config_path.exists() {
            let kept = gwt_config::Settings::load_from_path(config_path)
                .map_err(|error| error.to_string())?
                .agent
                .kept_versions;
            normalize_windows_path_key(&mut environment.profile_env);
            // A profile's own PATH replaces the one of the computer.
            let env = if environment.profile_env.contains_key("PATH") {
                &mut environment.profile_env
            } else {
                &mut environment.base_env
            };
            for (tool, version) in &kept {
                crate::kept_version::use_kept_version(env, tool, version);
            }
        }
        Ok(environment)
    }

    fn from_environment_profile_with_base<I>(
        config_path: &Path,
        project: Option<&str>,
        base_env: I,
    ) -> Result<Self, String>
    where
        I: IntoIterator<Item = (String, String)>,
    {
        let mut settings = if config_path.exists() {
            gwt_config::Settings::load_from_path(config_path).map_err(|error| error.to_string())?
        } else {
            gwt_config::Settings::default()
        };
        settings.profiles.normalize_active_profile();
        let Some(profile) = settings.profiles.environment_profile(project) else {
            if let Some(name) =
                project.and_then(|key| settings.profiles.project_environments.as_ref()?.get(key))
            {
                if !name.is_empty() {
                    return Err(format!("assigned environment set not found: {name}"));
                }
            }
            return Ok(Self::from_base_env(base_env));
        };

        let inherited_remove_env = inherited_launch_scope_remove_env();
        let profile_remove_env = normalized_remove_env(&profile.disabled_env);
        let remove_env = merged_remove_env(&inherited_remove_env, &profile_remove_env);
        let mut base_env: HashMap<String, String> = base_env.into_iter().collect();
        normalize_windows_path_key(&mut base_env);
        for key in &remove_env {
            remove_env_key(&mut base_env, key);
        }
        apply_required_terminal_defaults(&mut base_env);

        Ok(Self {
            base_env,
            profile_env: profile.env_vars.clone(),
            remove_env,
            override_env: HashMap::new(),
        })
    }

    #[cfg(test)]
    fn from_active_profile_for_runtime_with_base<I>(
        config_path: &Path,
        runtime_target: LaunchRuntimeTarget,
        base_env: I,
    ) -> Result<Self, String>
    where
        I: IntoIterator<Item = (String, String)>,
    {
        match runtime_target {
            LaunchRuntimeTarget::Host => {
                Self::from_active_profile_with_base(config_path, hydrate_host_base_env(base_env))
            }
            LaunchRuntimeTarget::Docker => Self::from_active_profile_with_base(
                config_path,
                std::iter::empty::<(String, String)>(),
            ),
        }
    }

    /// Set the project root as a launch-derived override.
    ///
    /// Also exports `GWT_REPO_HASH` and `GWT_WORKTREE_HASH` derived from the
    /// same resolved path. These travel with `GWT_PROJECT_ROOT` so that
    /// skill-driven index runner calls can reconstruct the on-disk DB path
    /// without re-deriving the hashes on every invocation (Issue #2933 /
    /// SPEC-1939 US-2 AC-11). This is the canonical injection point after the
    /// worktree is resolved; the hashes are omitted (rather than blanked) when
    /// the path has no `origin` remote or cannot be canonicalized.
    pub fn with_project_root(mut self, project_root: impl AsRef<Path>) -> Self {
        let project_root =
            gwt_core::paths::normalize_windows_child_process_path(project_root.as_ref());
        self.override_env.insert(
            GWT_PROJECT_ROOT_ENV.to_string(),
            project_root.display().to_string(),
        );
        if let Some(repo_hash) = gwt_core::repo_hash::detect_repo_hash(&project_root) {
            self.override_env.insert(
                GWT_REPO_HASH_ENV.to_string(),
                repo_hash.as_str().to_string(),
            );
        }
        if let Ok(worktree_hash) = gwt_core::worktree_hash::compute_worktree_hash(&project_root) {
            self.override_env.insert(
                GWT_WORKTREE_HASH_ENV.to_string(),
                worktree_hash.as_str().to_string(),
            );
        }
        self
    }

    /// Materialize environment and capture non-secret authentication-root provenance.
    pub fn apply_to_config(&self, config: &mut crate::LaunchConfig) {
        let caller_codex_home = env_value(&config.env_vars, "CODEX_HOME")
            .ok()
            .flatten()
            .is_some();
        let caller_home = env_value(&config.env_vars, "HOME").ok().flatten().is_some();
        self.apply_to_parts(&mut config.env_vars, &mut config.remove_env);
        config.codex_auth_root = None;
        let Some(cwd) = config.working_dir.as_deref() else {
            return;
        };
        let Some((path, key)) = codex_auth_root_path(config, cwd) else {
            return;
        };
        let caller_selected = if key == "CODEX_HOME" {
            caller_codex_home
        } else {
            caller_home
        };
        let origin = if caller_selected {
            CodexAuthRootOrigin::CallerEnv
        } else if env_value(&self.profile_env, key).ok().flatten().is_some() {
            CodexAuthRootOrigin::Profile
        } else {
            CodexAuthRootOrigin::Host
        };
        config.codex_auth_root = Some(CodexAuthRoot { path, origin });
    }

    /// Merge this environment into spawn parts.
    ///
    /// Merge order is profile/base env, inherited env removals, explicit launch
    /// env, and finally launch-derived overrides.
    pub fn apply_to_parts(
        &self,
        env_vars: &mut HashMap<String, String>,
        remove_env: &mut Vec<String>,
    ) {
        let explicit_env = std::mem::take(env_vars);
        let merged_remove_env = merged_remove_env(&self.remove_env, remove_env);

        let mut merged_env = self.base_env.clone();
        for key in &merged_remove_env {
            remove_env_key(&mut merged_env, key);
        }
        merged_env.extend(self.profile_env.clone());
        merged_env.extend(explicit_env);
        merged_env.extend(self.override_env.clone());

        *env_vars = merged_env;
        *remove_env = merged_remove_env;
    }

    /// Return the resolved environment and inherited env removal list.
    pub fn into_parts(mut self) -> (HashMap<String, String>, Vec<String>) {
        self.base_env.extend(std::mem::take(&mut self.profile_env));
        self.base_env.extend(std::mem::take(&mut self.override_env));
        (self.base_env, self.remove_env)
    }

    pub fn remove_env(&self) -> &[String] {
        &self.remove_env
    }
}

fn apply_required_terminal_defaults(env: &mut HashMap<String, String>) {
    for key in INHERITED_TERMINAL_COLOR_SUPPRESSOR_ENV_KEYS {
        remove_env_key(env, key);
    }
    let replace_term = env
        .get("TERM")
        .map(|value| value.trim().is_empty() || value.eq_ignore_ascii_case("dumb"))
        .unwrap_or(true);
    if replace_term {
        env.insert("TERM".to_string(), "xterm-256color".to_string());
    }
    let replace_colorterm = env
        .get("COLORTERM")
        .map(|value| value.trim().is_empty())
        .unwrap_or(true);
    if replace_colorterm {
        env.insert("COLORTERM".to_string(), "truecolor".to_string());
    }
}

fn inherited_terminal_color_suppressor_remove_env() -> Vec<String> {
    INHERITED_TERMINAL_COLOR_SUPPRESSOR_ENV_KEYS
        .iter()
        .map(|key| (*key).to_string())
        .collect()
}

fn inherited_launch_scope_remove_env() -> Vec<String> {
    merged_remove_env(
        &inherited_terminal_color_suppressor_remove_env(),
        &inherited_launch_env_keys()
            .map(str::to_string)
            .collect::<Vec<_>>(),
    )
}

/// The names an agent must not get from the environment gwt itself runs in.
fn inherited_launch_env_keys() -> impl Iterator<Item = &'static str> {
    let inside_agent =
        gwt_core::env::var_os(GWT_SESSION_ID_ENV).is_some_and(|session| !session.is_empty());
    let parent_account = if inside_agent {
        PARENT_ACCOUNT_ENV_KEYS
    } else {
        &[]
    };
    INHERITED_LAUNCH_ENV_KEYS
        .iter()
        .chain(parent_account)
        .copied()
}

fn remove_inherited_launch_env(env: &mut HashMap<String, String>) {
    for key in inherited_launch_env_keys() {
        remove_env_key(env, key);
    }
}

fn remove_env_key(env: &mut HashMap<String, String>, key: &str) {
    #[cfg(windows)]
    env.retain(|candidate, _| !candidate.eq_ignore_ascii_case(key));

    #[cfg(not(windows))]
    env.remove(key);
}

#[cfg(windows)]
fn normalize_windows_path_key(env: &mut HashMap<String, String>) {
    if env.contains_key("PATH") {
        return;
    }
    let Some(existing_key) = env
        .keys()
        .find(|key| key.eq_ignore_ascii_case("PATH"))
        .cloned()
    else {
        return;
    };
    if let Some(value) = env.remove(&existing_key) {
        env.insert("PATH".to_string(), value);
    }
}

#[cfg(not(windows))]
fn normalize_windows_path_key(_env: &mut HashMap<String, String>) {}

#[cfg(windows)]
fn hydrate_host_path(env: &mut HashMap<String, String>) {
    let Some(home) = env
        .iter()
        .find(|(key, value)| key.eq_ignore_ascii_case("USERPROFILE") && !value.trim().is_empty())
        .map(|(_, value)| PathBuf::from(value))
    else {
        return;
    };
    let before = env.get("PATH").cloned().unwrap_or_default();
    let mut entries: Vec<_> = std::env::split_paths(&before).collect();
    let mut push = |path: PathBuf| {
        let known = |entry: &PathBuf| entry.as_os_str().eq_ignore_ascii_case(path.as_os_str());
        if !path.as_os_str().is_empty() && !entries.iter().any(known) && path.is_dir() {
            entries.push(path);
        }
    };
    for relative in [r".bun\bin", r".local\bin", r".cargo\bin", r".grok\bin"] {
        push(home.join(relative));
    }
    // The setting is of the person gwt runs as, not of another home.
    if dirs_match(&home, gwt_core::env::var_os("USERPROFILE")) {
        if let Some(path) = gwt_core::process::windows_user_path() {
            std::env::split_paths(&path).for_each(push);
        }
    }
    if let Ok(path) = std::env::join_paths(&entries) {
        if !path.is_empty() {
            env.insert("PATH".to_string(), path.to_string_lossy().into_owned());
        }
    }
}

#[cfg(windows)]
fn dirs_match(home: &Path, own: Option<std::ffi::OsString>) -> bool {
    own.is_some_and(|own| home.as_os_str().eq_ignore_ascii_case(own))
}

#[cfg(not(windows))]
fn hydrate_host_path(env: &mut HashMap<String, String>) {
    let mut entries = env
        .get("PATH")
        .map(|path| std::env::split_paths(path).collect::<Vec<_>>())
        .unwrap_or_default();

    #[cfg(target_os = "macos")]
    if let Some(path) = macos_path_helper_path(env.get("PATH").map(String::as_str)) {
        push_path_value(&mut entries, &path);
    }

    if let Some(home) = env.get("HOME").filter(|home| !home.trim().is_empty()) {
        let home = PathBuf::from(home);
        for relative in [".bun/bin", ".local/bin", ".cargo/bin", ".grok/bin"] {
            let candidate = home.join(relative);
            if candidate.is_dir() {
                push_unique_path(&mut entries, candidate);
            }
        }
    }

    if let Ok(path) = std::env::join_paths(&entries) {
        env.insert("PATH".to_string(), path.to_string_lossy().into_owned());
    }
}

#[cfg(target_os = "macos")]
fn macos_path_helper_path(current_path: Option<&str>) -> Option<String> {
    let mut command = gwt_core::process::hidden_command("/usr/libexec/path_helper");
    command.arg("-s");
    if let Some(path) = current_path {
        command.env("PATH", path);
    }
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    parse_macos_path_helper_output(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(target_os = "macos")]
fn parse_macos_path_helper_output(output: &str) -> Option<String> {
    let start = output.find("PATH=\"")? + "PATH=\"".len();
    let rest = &output[start..];
    let end = rest.find("\";")?;
    Some(rest[..end].to_string())
}

#[cfg(target_os = "macos")]
fn push_path_value(entries: &mut Vec<PathBuf>, value: &str) {
    for path in std::env::split_paths(value) {
        push_unique_path(entries, path);
    }
}

#[cfg(not(windows))]
fn push_unique_path(entries: &mut Vec<PathBuf>, path: PathBuf) {
    if path.as_os_str().is_empty() {
        return;
    }
    if !entries.iter().any(|entry| entry == &path) {
        entries.push(path);
    }
}

fn merged_remove_env(base: &[String], additional: &[String]) -> Vec<String> {
    base.iter()
        .chain(additional.iter())
        .filter_map(|key| {
            let trimmed = key.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn normalized_remove_env(disabled_env: &[String]) -> Vec<String> {
    disabled_env
        .iter()
        .filter_map(|key| {
            let trimmed = key.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, path::PathBuf};

    use gwt_config::{Profile, Settings};

    use super::*;

    /// tools-and-accounts AC-044: the version belongs to the tool, so moving to
    /// another account, or going on in a conversation, keeps it.
    #[cfg(unix)]
    #[test]
    fn every_account_of_a_tool_starts_its_kept_version() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let config_path = home.path().join("config.toml");
        let prefix = crate::kept_directory("claude", "2.1.300").unwrap();
        std::fs::create_dir_all(prefix.join("bin")).unwrap();
        let mut settings = Settings::default();
        settings
            .agent
            .kept_versions
            .insert("claude".into(), "2.1.300".into());
        settings.save(&config_path).unwrap();
        for (account, mode) in [
            ("first", crate::SessionMode::Normal),
            ("second", crate::SessionMode::Continue),
        ] {
            let mut config = crate::AgentLaunchBuilder::new(crate::AgentId::ClaudeCode)
                .session_mode(mode)
                .build();
            let account = home.path().join(account).to_string_lossy().into_owned();
            config
                .env_vars
                .insert("CLAUDE_CONFIG_DIR".into(), account.clone());
            LaunchEnvironment::on_host(
                &config_path,
                Some("project"),
                [("PATH".to_string(), "/usr/bin".to_string())],
            )
            .unwrap()
            .apply_to_config(&mut config);
            assert_eq!(config.env_vars["CLAUDE_CONFIG_DIR"], account);
            assert!(config.env_vars["PATH"].starts_with(&*prefix.to_string_lossy()));
            assert_eq!(config.env_vars["DISABLE_AUTOUPDATER"], "1");
        }
    }

    /// tools-and-accounts AC-044: what gwt starts finds the kept version first,
    /// also where the profile has a PATH of its own; letting it go restores all.
    #[test]
    fn a_kept_version_comes_first_on_this_computer_only() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let config = home.path().join("config.toml");
        let prefix = crate::kept_directory("codex", "0.160.0").unwrap();
        std::fs::create_dir_all(prefix.join("bin")).unwrap();
        let base = || HashMap::from([("PATH".to_string(), "/usr/bin".to_string())]);
        for profile_path in [None, Some("/profile/bin")] {
            let mut settings = Settings::default();
            if let Some(path) = profile_path {
                settings.profiles.profiles[0]
                    .env_vars
                    .insert("PATH".into(), path.into());
            }
            settings.save(&config).unwrap();
            let without = LaunchEnvironment::on_host(&config, None, base()).unwrap();
            settings
                .agent
                .kept_versions
                .insert("codex".into(), "0.160.0".into());
            settings.save(&config).unwrap();
            let (env, _) = LaunchEnvironment::on_host(&config, None, base())
                .unwrap()
                .into_parts();
            let own = profile_path.unwrap_or("/usr/bin");
            assert!(env["PATH"].starts_with(&*prefix.to_string_lossy()));
            assert!(env["PATH"].ends_with(own), "{}", env["PATH"]);

            settings.agent.kept_versions.clear();
            settings.save(&config).unwrap();
            assert_eq!(
                LaunchEnvironment::on_host(&config, None, base()).unwrap(),
                without
            );
            settings
                .agent
                .kept_versions
                .insert("codex".into(), "0.160.0".into());
            settings.save(&config).unwrap();
            let (docker, _) =
                LaunchEnvironment::from_active_profile(&config, LaunchRuntimeTarget::Docker)
                    .unwrap()
                    .into_parts();
            assert_eq!(docker.get("PATH").map(String::as_str), profile_path);
        }
    }

    #[cfg(unix)]
    #[test]
    fn host_process_env_lossily_decodes_non_unicode_entries() {
        use std::os::unix::ffi::OsStringExt;

        const CHILD: &str = "GWT_TEST_NON_UTF8_PROCESS_ENV_CHILD";
        const KEY: &str = "GWT_TEST_NON_UTF8_PROCESS_ENV";
        let invalid_value = std::ffi::OsString::from_vec(vec![b'f', b'o', 0x80, b'o']);
        let expected_value = invalid_value.to_string_lossy().into_owned();
        if std::env::var_os(CHILD).is_some() {
            assert_eq!(host_process_env().get(KEY), Some(&expected_value));
            return;
        }

        let output = gwt_core::process::hidden_command(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "environment::tests::host_process_env_lossily_decodes_non_unicode_entries",
            ])
            .env(CHILD, "1")
            .env(KEY, invalid_value)
            .output()
            .expect("run non-UTF8 environment child test");
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
    }

    fn write_profile_config(profile: Profile) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let profile_name = profile.name.clone();
        let mut settings = Settings::default();
        settings.profiles.profiles = vec![profile];
        settings.profiles.active = Some(profile_name);
        settings.save(&path).unwrap();
        (dir, path)
    }

    fn dev_profile() -> Profile {
        let mut profile = Profile::new("dev");
        profile
            .env_vars
            .insert("PATH".to_string(), "/profile/bin".to_string());
        profile
            .env_vars
            .insert("PROFILE_ONLY".to_string(), "yes".to_string());
        profile.disabled_env = vec!["SECRET".to_string()];
        profile
    }

    #[test]
    fn codex_auth_root_tracks_host_profile_and_caller_at_materialization() {
        use crate::{AgentId, AgentLaunchBuilder, CodexAuthRootOrigin, Session};
        let root = tempfile::tempdir().unwrap();
        let host = root.path().join("host");
        let profile = root.path().join("profile");
        let caller = root.path().join("caller");
        for path in [&host, &profile, &caller] {
            std::fs::create_dir(path).unwrap();
        }
        let mut profile_settings = Profile::new("reset-proof");
        // Keep profile fixture alive for the actual materialization below.
        let (_empty_dir, empty_profile_path) = write_profile_config(profile_settings.clone());
        let host_env = HashMap::from([("CODEX_HOME".to_string(), host.display().to_string())]);
        let launch_env =
            LaunchEnvironment::from_active_profile_with_base(&empty_profile_path, host_env.clone())
                .unwrap();
        let mut config = AgentLaunchBuilder::new(AgentId::Codex).build();
        config.working_dir = Some(root.path().to_path_buf());
        launch_env.apply_to_config(&mut config);
        let session = Session::from_launch_config(root.path(), "work/test", &config);
        let proof = session.codex_auth_root.unwrap();
        assert_eq!(proof.path, dunce::canonicalize(&host).unwrap());
        assert_eq!(proof.origin, CodexAuthRootOrigin::Host);

        profile_settings
            .env_vars
            .insert("CODEX_HOME".into(), profile.display().to_string());
        let (_profile_dir, profile_path) = write_profile_config(profile_settings);
        let launch_env =
            LaunchEnvironment::from_active_profile_with_base(&profile_path, host_env).unwrap();
        let mut config = AgentLaunchBuilder::new(AgentId::Codex).build();
        config.working_dir = Some(root.path().to_path_buf());
        launch_env.apply_to_config(&mut config);
        let proof = Session::from_launch_config(root.path(), "work/test", &config)
            .codex_auth_root
            .unwrap();
        assert_eq!(proof.path, dunce::canonicalize(&profile).unwrap());
        assert_eq!(proof.origin, CodexAuthRootOrigin::Profile);

        let mut config = AgentLaunchBuilder::new(AgentId::Codex).build();
        config.working_dir = Some(root.path().to_path_buf());
        config
            .env_vars
            .insert("CODEX_HOME".into(), caller.display().to_string());
        launch_env.apply_to_config(&mut config);
        let session = Session::from_launch_config(root.path(), "work/test", &config);
        assert_eq!(
            session.codex_auth_root.as_ref().unwrap().path,
            dunce::canonicalize(&caller).unwrap()
        );
        assert_eq!(
            session.codex_auth_root.as_ref().unwrap().origin,
            CodexAuthRootOrigin::CallerEnv
        );
        let sessions = root.path().join("sessions");
        session.save(&sessions).unwrap();
        assert_eq!(
            Session::load(&sessions.join(format!("{}.toml", session.id)))
                .unwrap()
                .codex_auth_root,
            session.codex_auth_root
        );
        config
            .env_vars
            .insert("CODEX_HOME".into(), host.display().to_string());
        assert!(
            Session::from_launch_config(root.path(), "work/test", &config)
                .codex_auth_root
                .is_none(),
            "post-materialization root changes must invalidate the proof"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn codex_auth_root_home_fallback_records_winning_source() {
        use crate::{AgentId, AgentLaunchBuilder, CodexAuthRootOrigin, Session};
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join(".codex")).unwrap();
        let mut profile = Profile::new("reset-proof");
        profile
            .env_vars
            .insert("HOME".into(), root.path().display().to_string());
        let (_dir, path) = write_profile_config(profile);
        let env = LaunchEnvironment::from_active_profile_with_base(&path, HashMap::new()).unwrap();
        let mut config = AgentLaunchBuilder::new(AgentId::Codex).build();
        config.working_dir = Some(root.path().to_path_buf());
        env.apply_to_config(&mut config);
        let proof = Session::from_launch_config(root.path(), "work/test", &config)
            .codex_auth_root
            .unwrap();
        assert_eq!(proof.origin, CodexAuthRootOrigin::Profile);
        assert_eq!(
            proof.path,
            dunce::canonicalize(root.path().join(".codex")).unwrap()
        );
    }

    #[test]
    fn codex_auth_root_missing_legacy_and_non_host_are_unproven() {
        use crate::{AgentId, AgentLaunchBuilder, Session};
        let root = tempfile::tempdir().unwrap();
        let mut config = AgentLaunchBuilder::new(AgentId::Codex).build();
        config.working_dir = Some(root.path().to_path_buf());
        let env = LaunchEnvironment::empty();
        env.apply_to_config(&mut config);
        assert!(
            Session::from_launch_config(root.path(), "work/test", &config)
                .codex_auth_root
                .is_none()
        );
        config
            .env_vars
            .insert("CODEX_HOME".into(), root.path().display().to_string());
        config.runtime_target = LaunchRuntimeTarget::Docker;
        env.apply_to_config(&mut config);
        assert!(
            Session::from_launch_config(root.path(), "work/test", &config)
                .codex_auth_root
                .is_none()
        );
        let legacy = Session::new(root.path(), "work/test", AgentId::Codex);
        let sessions = root.path().join("sessions");
        legacy.save(&sessions).unwrap();
        assert!(Session::load(&sessions.join(format!("{}.toml", legacy.id)))
            .unwrap()
            .codex_auth_root
            .is_none());
    }

    #[test]
    fn codex_auth_root_does_not_certify_alternative_api_credentials() {
        use crate::{AgentId, AgentLaunchBuilder, Session};
        let root = tempfile::tempdir().unwrap();
        let env = LaunchEnvironment::from_base_env(HashMap::from([
            ("CODEX_HOME".to_string(), root.path().display().to_string()),
            ("OPENAI_API_KEY".to_string(), "fixture-only".to_string()),
        ]));
        let mut config = AgentLaunchBuilder::new(AgentId::Codex).build();
        config.working_dir = Some(root.path().to_path_buf());
        env.apply_to_config(&mut config);
        assert!(
            Session::from_launch_config(root.path(), "work/test", &config)
                .codex_auth_root
                .is_none()
        );
    }

    #[test]
    fn codex_auth_root_rejects_profile_or_auth_config_but_keeps_normal_flags() {
        use crate::{AgentId, AgentLaunchBuilder, Session};
        let root = tempfile::tempdir().unwrap();
        let env = LaunchEnvironment::from_base_env(HashMap::from([(
            "CODEX_HOME".to_string(),
            root.path().display().to_string(),
        )]));
        let mut config = AgentLaunchBuilder::new(AgentId::Codex).build();
        config.working_dir = Some(root.path().to_path_buf());
        env.apply_to_config(&mut config);
        assert!(
            Session::from_launch_config(root.path(), "work/test", &config)
                .codex_auth_root
                .is_some(),
            "normal generated sandbox/config flags must remain eligible"
        );
        config.args.extend([
            "--config".to_string(),
            "\"forced_chatgpt_workspace_id\"=other".to_string(),
        ]);
        assert!(
            Session::from_launch_config(root.path(), "work/test", &config)
                .codex_auth_root
                .is_none()
        );
        config.args.truncate(config.args.len() - 2);
        config.args.push("--profile=other".to_string());
        assert!(
            Session::from_launch_config(root.path(), "work/test", &config)
                .codex_auth_root
                .is_none()
        );
    }

    fn expected_launch_remove_env(additional: &[&str]) -> Vec<String> {
        let additional = additional
            .iter()
            .map(|key| (*key).to_string())
            .collect::<Vec<_>>();
        merged_remove_env(&inherited_launch_scope_remove_env(), &additional)
    }

    #[test]
    fn merges_active_profile_over_host_base() {
        let (_dir, config_path) = write_profile_config(dev_profile());
        let base_env = vec![
            ("PATH".to_string(), "/usr/bin".to_string()),
            ("KEEP".to_string(), "base".to_string()),
            ("SECRET".to_string(), "old".to_string()),
        ];

        let (env, remove_env) =
            LaunchEnvironment::from_active_profile_with_base(&config_path, base_env)
                .unwrap()
                .into_parts();

        assert_eq!(env.get("PATH").map(String::as_str), Some("/profile/bin"));
        assert_eq!(env.get("KEEP").map(String::as_str), Some("base"));
        assert_eq!(env.get("PROFILE_ONLY").map(String::as_str), Some("yes"));
        assert_eq!(env.get("TERM").map(String::as_str), Some("xterm-256color"));
        assert_eq!(env.get("COLORTERM").map(String::as_str), Some("truecolor"));
        assert!(!env.contains_key("SECRET"));
        assert_eq!(remove_env, expected_launch_remove_env(&["SECRET"]));
    }

    #[test]
    fn uses_empty_base_for_docker_runtime() {
        let (_dir, config_path) = write_profile_config(dev_profile());
        let base_env = vec![
            ("PATH".to_string(), "/usr/bin".to_string()),
            ("HOST_ONLY".to_string(), "1".to_string()),
            ("SECRET".to_string(), "old".to_string()),
        ];

        let (env, remove_env) = LaunchEnvironment::from_active_profile_for_runtime_with_base(
            &config_path,
            LaunchRuntimeTarget::Docker,
            base_env,
        )
        .unwrap()
        .into_parts();

        assert_eq!(env.get("PATH").map(String::as_str), Some("/profile/bin"));
        assert_eq!(env.get("PROFILE_ONLY").map(String::as_str), Some("yes"));
        assert_eq!(env.get("TERM").map(String::as_str), Some("xterm-256color"));
        assert_eq!(env.get("COLORTERM").map(String::as_str), Some("truecolor"));
        assert!(!env.contains_key("HOST_ONLY"));
        assert!(!env.contains_key("SECRET"));
        assert_eq!(remove_env, expected_launch_remove_env(&["SECRET"]));
    }

    #[test]
    fn applies_profile_base_then_explicit_env_then_project_root() {
        let (_dir, config_path) = write_profile_config(dev_profile());
        let base_env = vec![
            ("PATH".to_string(), "/usr/bin".to_string()),
            ("KEEP".to_string(), "base".to_string()),
            ("SECRET".to_string(), "old".to_string()),
            (
                "GWT_AGENT_MEMBER_ID".to_string(),
                "parent-member".to_string(),
            ),
            (
                "GWT_AGENT_RESERVATION_ID".to_string(),
                "parent-reservation".to_string(),
            ),
            ("GWT_AGENT_NAME".to_string(), "Parent Agent".to_string()),
        ];
        let launch_env = LaunchEnvironment::from_active_profile_with_base(&config_path, base_env)
            .unwrap()
            .with_project_root("/tmp/new-root");
        let mut env_vars = HashMap::from([
            ("PATH".to_string(), "/explicit/bin".to_string()),
            ("EXPLICIT".to_string(), "1".to_string()),
            (
                "GWT_AGENT_MEMBER_ID".to_string(),
                "child-member".to_string(),
            ),
            (
                "GWT_AGENT_RESERVATION_ID".to_string(),
                "child-reservation".to_string(),
            ),
            ("GWT_AGENT_NAME".to_string(), "Child Agent".to_string()),
            (
                "GWT_PROJECT_ROOT".to_string(),
                "/tmp/stale-root".to_string(),
            ),
        ]);
        let mut remove_env = vec!["EXPLICIT_REMOVE".to_string()];

        launch_env.apply_to_parts(&mut env_vars, &mut remove_env);

        assert_eq!(
            env_vars.get("PATH").map(String::as_str),
            Some("/explicit/bin")
        );
        assert_eq!(env_vars.get("KEEP").map(String::as_str), Some("base"));
        assert_eq!(env_vars.get("EXPLICIT").map(String::as_str), Some("1"));
        assert_eq!(
            env_vars.get("GWT_PROJECT_ROOT").map(String::as_str),
            Some("/tmp/new-root")
        );
        assert!(!env_vars.contains_key("SECRET"));
        assert_eq!(
            env_vars.get("GWT_AGENT_MEMBER_ID").map(String::as_str),
            Some("child-member")
        );
        assert_eq!(
            env_vars.get("GWT_AGENT_RESERVATION_ID").map(String::as_str),
            Some("child-reservation")
        );
        assert_eq!(
            env_vars.get("GWT_AGENT_NAME").map(String::as_str),
            Some("Child Agent")
        );
        assert_eq!(
            remove_env,
            expected_launch_remove_env(&["EXPLICIT_REMOVE", "SECRET"])
        );
    }

    #[test]
    fn with_project_root_exports_repo_and_worktree_hashes() {
        // Issue #2933 / SPEC-1939 US-2 AC-11: with_project_root must export
        // GWT_REPO_HASH and GWT_WORKTREE_HASH alongside GWT_PROJECT_ROOT so the
        // skill-driven index runner can reconstruct the DB path. A bare
        // `.git/config` with an origin remote is enough — detect_repo_hash reads
        // it directly without invoking the git binary.
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(
            repo.join(".git/config"),
            "[remote \"origin\"]\n    url = https://github.com/akiojin/gwt.git\n",
        )
        .unwrap();

        let (env, _) = LaunchEnvironment::empty()
            .with_project_root(&repo)
            .into_parts();

        assert!(env.contains_key(GWT_PROJECT_ROOT_ENV));

        let normalized = gwt_core::paths::normalize_windows_child_process_path(&repo);
        let expected_repo =
            gwt_core::repo_hash::compute_repo_hash("https://github.com/akiojin/gwt.git");
        assert_eq!(
            env.get(GWT_REPO_HASH_ENV).map(String::as_str),
            Some(expected_repo.as_str())
        );
        let expected_wt = gwt_core::worktree_hash::compute_worktree_hash(&normalized).unwrap();
        assert_eq!(
            env.get(GWT_WORKTREE_HASH_ENV).map(String::as_str),
            Some(expected_wt.as_str())
        );
    }

    #[test]
    fn with_project_root_omits_hashes_without_git_repo() {
        // A non-git directory has no origin: GWT_PROJECT_ROOT is still set, but
        // the hashes are simply omitted (no panic, no empty values).
        let dir = tempfile::tempdir().unwrap();
        let (env, _) = LaunchEnvironment::empty()
            .with_project_root(dir.path())
            .into_parts();

        assert!(env.contains_key(GWT_PROJECT_ROOT_ENV));
        assert!(!env.contains_key(GWT_REPO_HASH_ENV));
    }

    #[test]
    fn windows_launch_paths_project_root_strips_provider_and_verbatim_prefixes() {
        let (env, _) = LaunchEnvironment::empty()
            .with_project_root(
                r"Microsoft.PowerShell.Core\FileSystem::\\?\E:\gwt\work\20260525-0919",
            )
            .into_parts();

        assert_eq!(
            env.get(GWT_PROJECT_ROOT_ENV).map(String::as_str),
            Some(r"E:\gwt\work\20260525-0919")
        );
    }

    #[test]
    fn windows_launch_paths_project_root_strips_unc_verbatim_prefix() {
        let (env, _) = LaunchEnvironment::empty()
            .with_project_root(r"\\?\UNC\server\share\work")
            .into_parts();

        assert_eq!(
            env.get(GWT_PROJECT_ROOT_ENV).map(String::as_str),
            Some(r"\\server\share\work")
        );
    }

    #[test]
    fn remove_env_suppresses_inherited_env_without_suppressing_profile_env() {
        let (_dir, config_path) = write_profile_config(dev_profile());
        let base_env = vec![
            ("PATH".to_string(), "/usr/bin".to_string()),
            ("KEEP".to_string(), "base".to_string()),
        ];
        let launch_env =
            LaunchEnvironment::from_active_profile_with_base(&config_path, base_env).unwrap();
        let mut env_vars = HashMap::new();
        let mut remove_env = vec!["PATH".to_string()];

        launch_env.apply_to_parts(&mut env_vars, &mut remove_env);

        assert_eq!(
            env_vars.get("PATH").map(String::as_str),
            Some("/profile/bin")
        );
        assert_eq!(env_vars.get("KEEP").map(String::as_str), Some("base"));
        assert_eq!(remove_env, expected_launch_remove_env(&["PATH", "SECRET"]));
    }

    #[test]
    fn migrated_project_environment_suppresses_the_inherited_token() {
        let mut profile = Profile::new("legacy");
        profile.disabled_env.push("GITHUB_TOKEN".into());
        let (_dir, config_path) = write_profile_config(profile);
        gwt_config::Settings::update_at_path(&config_path, |settings| {
            settings
                .profiles
                .migrate_environment_assignments(["existing"]);
            settings.profiles.register_environment_project("new");
            Ok(())
        })
        .unwrap();

        for project in [Some("existing"), None, Some("unregistered"), Some("new")] {
            let (env, removed) = LaunchEnvironment::from_environment_profile_with_base(
                &config_path,
                project,
                [("GITHUB_TOKEN".into(), "synthetic".into())],
            )
            .unwrap()
            .into_parts();
            assert_eq!(env.contains_key("GITHUB_TOKEN"), project == Some("new"));
            assert_eq!(
                removed.iter().any(|name| name == "GITHUB_TOKEN"),
                project != Some("new"),
            );
        }
    }

    #[test]
    fn from_base_env_installs_terminal_defaults() {
        let base_env = vec![("PATH".to_string(), "/usr/bin".to_string())];

        let (env, remove_env) = LaunchEnvironment::from_base_env(base_env).into_parts();

        assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin"));
        assert_eq!(env.get("TERM").map(String::as_str), Some("xterm-256color"));
        assert_eq!(env.get("COLORTERM").map(String::as_str), Some("truecolor"));
        assert_eq!(remove_env, expected_launch_remove_env(&[]));
    }

    #[cfg(windows)]
    #[test]
    fn from_base_env_normalizes_windows_path_key() {
        let base_env = vec![("Path".to_string(), r"C:\Windows\System32".to_string())];

        let (env, _) = LaunchEnvironment::from_base_env(base_env).into_parts();

        assert_eq!(
            env.get("PATH").map(String::as_str),
            Some(r"C:\Windows\System32")
        );
        assert!(
            !env.contains_key("Path"),
            "launch env must expose one canonical PATH key"
        );
    }

    #[cfg(windows)]
    #[test]
    fn compute_hydrated_path_reads_windows_path_key() {
        let base_env = vec![("Path".to_string(), r"C:\Windows\System32".to_string())];

        assert_eq!(
            compute_hydrated_path(base_env).as_deref(),
            Some(r"C:\Windows\System32")
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_folders_installers_use_are_added_on_windows() {
        let home = tempfile::tempdir().expect("home");
        let bin = home.path().join(r".local\bin");
        std::fs::create_dir_all(&bin).expect("bin");
        let path_in = |entries: &str| {
            let env = [
                ("Path", entries),
                ("USERPROFILE", home.path().to_str().unwrap()),
            ];
            let env = env.map(|(key, value)| (key.to_string(), value.to_string()));
            compute_hydrated_path(env).expect("PATH")
        };
        let once = path_in(r"C:\Windows\System32");
        let entries: Vec<_> = std::env::split_paths(&once).collect();
        assert_eq!(entries, [PathBuf::from(r"C:\Windows\System32"), bin]);
        assert_eq!(path_in(&once), once, "nothing is added twice");
    }

    #[test]
    fn from_base_env_replaces_dumb_terminal_type_and_suppresses_inherited_no_color() {
        let base_env = vec![
            ("PATH".to_string(), "/usr/bin".to_string()),
            ("TERM".to_string(), "dumb".to_string()),
            ("COLORTERM".to_string(), String::new()),
            ("NO_COLOR".to_string(), "1".to_string()),
        ];

        let (env, remove_env) = LaunchEnvironment::from_base_env(base_env).into_parts();

        assert_eq!(env.get("TERM").map(String::as_str), Some("xterm-256color"));
        assert_eq!(env.get("COLORTERM").map(String::as_str), Some("truecolor"));
        assert!(
            !env.contains_key("NO_COLOR"),
            "inherited NO_COLOR must not suppress colors in gwt terminal panes"
        );
        assert_eq!(
            remove_env,
            expected_launch_remove_env(&[]),
            "NO_COLOR and parent launch scope must be removed from the inherited process env"
        );
    }

    #[test]
    fn profile_env_can_explicitly_disable_terminal_colors() {
        let mut profile = dev_profile();
        profile
            .env_vars
            .insert("NO_COLOR".to_string(), "1".to_string());
        let (_dir, config_path) = write_profile_config(profile);
        let base_env = vec![
            ("PATH".to_string(), "/usr/bin".to_string()),
            ("NO_COLOR".to_string(), "1".to_string()),
        ];

        let (env, remove_env) =
            LaunchEnvironment::from_active_profile_with_base(&config_path, base_env)
                .unwrap()
                .into_parts();

        assert_eq!(env.get("NO_COLOR").map(String::as_str), Some("1"));
        assert_eq!(
            remove_env,
            expected_launch_remove_env(&["SECRET"]),
            "profile NO_COLOR is explicit env and should be re-applied after inherited env removal"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn host_runtime_expands_minimal_gui_path_with_existing_user_bins() {
        let home = tempfile::tempdir().unwrap();
        for relative in [".bun/bin", ".local/bin", ".cargo/bin", ".grok/bin"] {
            std::fs::create_dir_all(home.path().join(relative)).unwrap();
        }
        let (_dir, config_path) = write_profile_config(Profile::new("default"));
        let base_env = vec![
            (
                "PATH".to_string(),
                "/usr/bin:/bin:/usr/sbin:/sbin".to_string(),
            ),
            ("HOME".to_string(), home.path().display().to_string()),
        ];

        let (env, _) = LaunchEnvironment::from_active_profile_for_runtime_with_base(
            &config_path,
            LaunchRuntimeTarget::Host,
            base_env,
        )
        .unwrap()
        .into_parts();

        let path = env.get("PATH").expect("PATH");
        let entries = std::env::split_paths(path).collect::<Vec<_>>();
        assert!(entries.contains(&home.path().join(".bun/bin")));
        assert!(entries.contains(&home.path().join(".local/bin")));
        assert!(entries.contains(&home.path().join(".cargo/bin")));
    }

    #[cfg(not(windows))]
    #[test]
    fn docker_runtime_does_not_import_host_user_bins() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".bun/bin")).unwrap();
        let (_dir, config_path) = write_profile_config(Profile::new("default"));

        let (env, _) = LaunchEnvironment::from_active_profile_for_runtime_with_base(
            &config_path,
            LaunchRuntimeTarget::Docker,
            vec![
                (
                    "PATH".to_string(),
                    "/usr/bin:/bin:/usr/sbin:/sbin".to_string(),
                ),
                ("HOME".to_string(), home.path().display().to_string()),
            ],
        )
        .unwrap()
        .into_parts();

        let entries = env
            .get("PATH")
            .map(|path| std::env::split_paths(path).collect::<Vec<_>>())
            .unwrap_or_default();
        assert!(!entries.contains(&home.path().join(".bun/bin")));
    }

    #[test]
    fn host_base_env_drops_inherited_launch_scoped_env() {
        let env = hydrate_host_base_env([
            ("PATH".to_string(), "/usr/bin".to_string()),
            (GWT_BIN_PATH_ENV.to_string(), "/stale/gwtd".to_string()),
            (GWT_SESSION_ID_ENV.to_string(), "parent-session".to_string()),
            (
                GWT_SESSION_RUNTIME_PATH_ENV.to_string(),
                "/tmp/parent.json".to_string(),
            ),
            (
                GWT_HOOK_FORWARD_TOKEN_ENV.to_string(),
                "secret-token".to_string(),
            ),
            (
                GWT_PANE_WS_URL_ENV.to_string(),
                "ws://127.0.0.1:45123/ws".to_string(),
            ),
            (GWT_PROJECT_ROOT_ENV.to_string(), "/old/project".to_string()),
            (
                "GWT_AGENT_MEMBER_ID".to_string(),
                "parent-member".to_string(),
            ),
            (
                "GWT_AGENT_RESERVATION_ID".to_string(),
                "parent-reservation".to_string(),
            ),
            ("GWT_AGENT_NAME".to_string(), "Parent Agent".to_string()),
        ]);

        let path_entries = env
            .get("PATH")
            .map(|path| std::env::split_paths(path).collect::<Vec<_>>())
            .unwrap_or_default();
        assert!(path_entries.contains(&PathBuf::from("/usr/bin")));
        assert!(!env.contains_key(GWT_BIN_PATH_ENV));
        assert!(!env.contains_key(GWT_SESSION_ID_ENV));
        assert!(!env.contains_key(GWT_SESSION_RUNTIME_PATH_ENV));
        assert!(!env.contains_key(GWT_HOOK_FORWARD_TOKEN_ENV));
        assert!(!env.contains_key(GWT_PANE_WS_URL_ENV));
        assert!(!env.contains_key(GWT_PROJECT_ROOT_ENV));
        assert!(!env.contains_key("GWT_AGENT_MEMBER_ID"));
        assert!(!env.contains_key("GWT_AGENT_RESERVATION_ID"));
        assert!(!env.contains_key("GWT_AGENT_NAME"));
    }

    #[cfg(windows)]
    #[test]
    fn host_base_env_drops_inherited_launch_scoped_env_case_insensitively() {
        let env = hydrate_host_base_env(
            INHERITED_LAUNCH_ENV_KEYS
                .iter()
                .map(|key| (key.to_ascii_lowercase(), format!("parent-{key}"))),
        );

        for key in INHERITED_LAUNCH_ENV_KEYS {
            assert!(
                !env.keys().any(|candidate| candidate.eq_ignore_ascii_case(key)),
                "parent launch-scoped value must be removed regardless of Windows env-key casing: {key}"
            );
        }
    }

    #[test]
    fn launch_environment_drops_claude_child_session_marker() {
        for key in [
            "CLAUDE_CODE_CHILD_SESSION",
            "CLAUDECODE",
            "CLAUDE_CODE_SESSION_ID",
            "CLAUDE_CODE_SESSION_ATTENDED",
        ] {
            let (env, remove_env) =
                LaunchEnvironment::from_base_env([(key.to_string(), "parent".to_string())])
                    .into_parts();

            assert!(!env.contains_key(key), "parent marker remains: {key}");
            assert!(remove_env.iter().any(|candidate| candidate == key));
        }
    }

    #[cfg(windows)]
    #[test]
    fn launch_environment_drops_claude_child_session_marker_with_windows_casing() {
        for key in [
            "Claude_Code_Child_Session",
            "ClaudeCode",
            "Claude_Code_Session_Id",
            "Claude_Code_Session_Attended",
        ] {
            let (env, remove_env) =
                LaunchEnvironment::from_base_env([(key.to_string(), "parent".to_string())])
                    .into_parts();

            assert!(!env
                .keys()
                .any(|candidate| candidate.eq_ignore_ascii_case(key)));
            assert!(remove_env
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(key)));
        }
    }

    #[test]
    fn child_process_does_not_inherit_claude_child_session_marker() {
        const MARKER: &str = "CLAUDE_CODE_CHILD_SESSION";
        let mut base_env = host_process_env();
        base_env.insert(MARKER.into(), "1".into());
        let (env, remove_env) = LaunchEnvironment::from_base_env(base_env).into_parts();
        #[cfg(not(windows))]
        let mut child = {
            let mut command = gwt_core::process::hidden_command("/bin/sh");
            command.args(["-c", "test \"${CLAUDE_CODE_CHILD_SESSION+x}\" != x"]);
            command
        };
        #[cfg(windows)]
        let mut child = {
            let mut command = gwt_core::process::hidden_command("cmd.exe");
            command.args([
                "/D",
                "/C",
                "if defined Claude_Code_Child_Session (exit /b 1) else (exit /b 0)",
            ]);
            command
        };
        child.env(MARKER, "1");
        for key in remove_env {
            child.env_remove(key);
        }
        assert!(child.envs(env).status().unwrap().success());
    }

    /// gwt can be started in an agent's terminal, and starts agents of its own.
    #[test]
    fn an_agent_does_not_get_the_account_of_the_agent_gwt_was_started_in() {
        use gwt_core::test_support::ScopedEnvOverride;
        let account = [MODEL_KEY_ENV]
            .iter()
            .chain(PARENT_ACCOUNT_ENV_KEYS)
            .map(|key| (key.to_string(), "of-the-parent".to_string()));
        let left = |base: HashMap<String, String>| {
            let (env, removed) = LaunchEnvironment::from_base_env(base).into_parts();
            let mut left: Vec<_> = env
                .into_iter()
                .filter(|(key, value)| {
                    let removed = removed.contains(key);
                    assert!(!removed, "{key} is set and removed");
                    value == "of-the-parent"
                })
                .map(|(key, _)| key)
                .collect();
            left.sort();
            left
        };

        let inside = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "parent");
        assert!(left(hydrate_host_base_env(account.clone())).is_empty());
        assert!(left(account.clone().collect()).is_empty());
        // What this launch sets itself still arrives.
        let (mut env, mut removed) = (HashMap::new(), Vec::new());
        env.insert("ANTHROPIC_BASE_URL".to_string(), "http://mine".to_string());
        LaunchEnvironment::from_base_env(account.clone()).apply_to_parts(&mut env, &mut removed);
        assert_eq!(env["ANTHROPIC_BASE_URL"], "http://mine");
        drop(inside);

        // Outside an agent these are the person's own settings.
        let _outside = ScopedEnvOverride::unset(GWT_SESSION_ID_ENV);
        assert_eq!(
            left(hydrate_host_base_env(account)),
            PARENT_ACCOUNT_ENV_KEYS
        );
    }

    #[test]
    fn launch_environment_removes_parent_launch_scope_from_the_spawn_contract() {
        let identity_keys = [
            "GWT_AGENT_MEMBER_ID",
            "GWT_AGENT_RESERVATION_ID",
            "GWT_AGENT_NAME",
        ];
        let base_env = INHERITED_LAUNCH_ENV_KEYS
            .iter()
            .chain(identity_keys.iter())
            .map(|key| ((*key).to_string(), format!("parent-{key}")))
            .collect::<Vec<_>>();

        let (env, remove_env) = LaunchEnvironment::from_base_env(base_env).into_parts();

        for key in INHERITED_LAUNCH_ENV_KEYS.iter().chain(identity_keys.iter()) {
            assert!(
                !env.contains_key(*key),
                "parent launch-scoped value must not remain in explicit env: {key}"
            );
            assert!(
                remove_env.iter().any(|candidate| candidate == key),
                "parent launch-scoped value must be removed from inherited child env: {key}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn launch_environment_removes_parent_scope_and_no_color_case_insensitively() {
        let base_env = INHERITED_LAUNCH_ENV_KEYS
            .iter()
            .map(|key| (key.to_ascii_lowercase(), format!("parent-{key}")))
            .chain(std::iter::once(("no_color".to_string(), "1".to_string())))
            .collect::<Vec<_>>();

        let (env, remove_env) = LaunchEnvironment::from_base_env(base_env).into_parts();

        for key in INHERITED_LAUNCH_ENV_KEYS
            .iter()
            .copied()
            .chain(INHERITED_TERMINAL_COLOR_SUPPRESSOR_ENV_KEYS.iter().copied())
        {
            assert!(
                !env.keys().any(|candidate| candidate.eq_ignore_ascii_case(key)),
                "inherited value must be absent from the explicit spawn env regardless of Windows env-key casing: {key}"
            );
            assert!(
                remove_env
                    .iter()
                    .any(|candidate| candidate.eq_ignore_ascii_case(key)),
                "spawn contract must remove the inherited Windows env key: {key}"
            );
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn compute_hydrated_path_preserves_existing_entries() {
        let home = tempfile::tempdir().unwrap();
        let base_env = vec![
            (
                "PATH".to_string(),
                "/usr/bin:/bin:/usr/sbin:/sbin".to_string(),
            ),
            ("HOME".to_string(), home.path().display().to_string()),
        ];

        let hydrated = compute_hydrated_path(base_env).expect("hydrated PATH");
        let entries = std::env::split_paths(&hydrated).collect::<Vec<_>>();

        assert!(entries.contains(&PathBuf::from("/usr/bin")));
        assert!(entries.contains(&PathBuf::from("/bin")));
        assert!(entries.contains(&PathBuf::from("/usr/sbin")));
        assert!(entries.contains(&PathBuf::from("/sbin")));
    }

    #[cfg(not(windows))]
    #[test]
    fn compute_hydrated_path_adds_user_bins_when_present() {
        let home = tempfile::tempdir().unwrap();
        for relative in [".bun/bin", ".local/bin", ".cargo/bin", ".grok/bin"] {
            std::fs::create_dir_all(home.path().join(relative)).unwrap();
        }
        let base_env = vec![
            ("PATH".to_string(), "/usr/bin".to_string()),
            ("HOME".to_string(), home.path().display().to_string()),
        ];

        let hydrated = compute_hydrated_path(base_env).expect("hydrated PATH");
        let entries = std::env::split_paths(&hydrated).collect::<Vec<_>>();

        assert!(entries.contains(&home.path().join(".bun/bin")));
        assert!(entries.contains(&home.path().join(".local/bin")));
        assert!(entries.contains(&home.path().join(".cargo/bin")));
    }

    #[cfg(not(windows))]
    #[test]
    fn compute_hydrated_path_is_idempotent() {
        let home = tempfile::tempdir().unwrap();
        for relative in [".bun/bin", ".cargo/bin"] {
            std::fs::create_dir_all(home.path().join(relative)).unwrap();
        }
        let base_env = vec![
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
            ("HOME".to_string(), home.path().display().to_string()),
        ];

        let first = compute_hydrated_path(base_env.clone()).expect("first hydration");
        let second = compute_hydrated_path(vec![
            ("PATH".to_string(), first.clone()),
            ("HOME".to_string(), home.path().display().to_string()),
        ])
        .expect("second hydration");

        let first_entries = std::env::split_paths(&first).collect::<Vec<_>>();
        let second_entries = std::env::split_paths(&second).collect::<Vec<_>>();
        assert_eq!(first_entries, second_entries);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn compute_hydrated_path_includes_macos_path_helper_paths() {
        let base_env = vec![
            (
                "PATH".to_string(),
                "/usr/bin:/bin:/usr/sbin:/sbin".to_string(),
            ),
            ("HOME".to_string(), String::new()),
        ];

        let hydrated = compute_hydrated_path(base_env).expect("hydrated PATH");
        let entries = std::env::split_paths(&hydrated).collect::<Vec<_>>();

        assert!(
            entries.contains(&PathBuf::from("/usr/local/bin")),
            "expected /usr/local/bin in hydrated PATH; got {hydrated}"
        );
    }

    #[test]
    fn apply_host_path_hydration_to_std_env_does_not_panic() {
        apply_host_path_hydration(process_env_lossy(), |_| {});
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn compute_hydrated_path_returns_empty_string_when_no_paths_available_on_linux() {
        // On Linux there is no path_helper, so an env with no PATH and no
        // HOME yields an empty hydrated PATH. The guard inside
        // apply_host_path_hydration_to_std_env must skip this case so that
        // `std::env::PATH` is never blanked.
        let result = compute_hydrated_path(Vec::<(String, String)>::new());
        assert_eq!(result.as_deref(), Some(""));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn apply_host_path_hydration_to_std_env_does_not_blank_path_when_no_inputs_on_linux() {
        let mut applied = false;
        apply_host_path_hydration(Vec::<(String, String)>::new(), |_| applied = true);
        assert!(!applied, "empty hydration must not write PATH");
    }

    #[cfg(not(windows))]
    #[test]
    fn apply_host_path_hydration_to_std_env_preserves_existing_path_entries() {
        let mut after = String::new();
        apply_host_path_hydration(
            vec![(
                "PATH".to_string(),
                "/usr/bin:/bin:/usr/sbin:/sbin".to_string(),
            )],
            |hydrated| after = hydrated.to_string(),
        );
        let entries = std::env::split_paths(&after).collect::<Vec<_>>();
        assert!(entries.contains(&PathBuf::from("/usr/bin")));
        assert!(entries.contains(&PathBuf::from("/bin")));
    }
}
