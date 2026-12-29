use std::{
    cell::RefCell,
    cmp::Ordering,
    collections::HashMap,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use super::{
    quick_start, HermesLaunchPreferences, LaunchWizardPreviousProfile,
    LaunchWizardPreviousProfiles, QuickStartEntry,
};

pub fn load_previous_launch_profile(
    repo_path: &Path,
    sessions_dir: &Path,
) -> Option<LaunchWizardPreviousProfile> {
    let sessions = load_launch_sessions(sessions_dir);
    previous_launch_profile_from_sessions(repo_path, &sessions)
}

pub fn load_previous_launch_profiles(sessions_dir: &Path) -> LaunchWizardPreviousProfiles {
    let sessions = load_launch_sessions(sessions_dir);
    previous_launch_profiles_from_sessions(&sessions)
}

pub fn previous_launch_profile_from_sessions(
    repo_path: &Path,
    sessions: &[gwt_agent::Session],
) -> Option<LaunchWizardPreviousProfile> {
    let repo_scope = LaunchProfileRepoScope::new(repo_path);
    let mut latest = None::<&gwt_agent::Session>;
    for session in sessions {
        // Comparing times is cheap, and comparing paths asks the filesystem. A
        // machine keeps tens of thousands of Sessions (Issue #8121).
        if !session.place_once
            && latest.is_none_or(|latest| launch_profile_session_cmp(session, latest).is_ge())
            && repo_scope.matches(session)
        {
            latest = Some(session);
        }
    }
    latest.cloned().map(previous_profile_from_session)
}

pub fn previous_launch_profiles_from_sessions(
    sessions: &[gwt_agent::Session],
) -> LaunchWizardPreviousProfiles {
    let mut latest_by_agent: HashMap<&str, &gwt_agent::Session> = HashMap::new();
    let mut latest_session = None::<&gwt_agent::Session>;

    // A start by hand says nothing of where and how the next one runs.
    for session in sessions.iter().filter(|session| !session.place_once) {
        let agent_id = session.agent_id.command();
        if latest_by_agent
            .get(agent_id)
            .is_none_or(|existing| launch_profile_session_cmp(session, existing).is_gt())
        {
            latest_by_agent.insert(agent_id, session);
        }
        if latest_session
            .is_none_or(|existing| launch_profile_session_cmp(session, existing).is_gt())
        {
            latest_session = Some(session);
        }
    }

    let by_agent = latest_by_agent
        .into_iter()
        .map(|(agent_id, session)| {
            (
                agent_id.to_string(),
                previous_profile_from_session(session.clone()),
            )
        })
        .collect();

    LaunchWizardPreviousProfiles {
        default_agent_id: latest_session.map(|session| session.agent_id.command().to_string()),
        by_agent,
        repo_local: None,
    }
}

/// SPEC-2014 FR-032/FR-035: per-agent global preference に加え、repo-local
/// 最新 successful session profile を `repo_local` 経路として併せ持つ
/// `LaunchWizardPreviousProfiles` を構築する。
pub fn previous_launch_profiles_for_repo_from_sessions(
    repo_path: &Path,
    sessions: &[gwt_agent::Session],
) -> LaunchWizardPreviousProfiles {
    let mut profiles = previous_launch_profiles_from_sessions(sessions);
    profiles.repo_local = previous_launch_profile_from_sessions(repo_path, sessions);
    profiles
}

pub(super) fn load_launch_sessions(sessions_dir: &Path) -> Vec<gwt_agent::Session> {
    gwt_agent::session_ledger::load_sessions(sessions_dir).unwrap_or_default()
}

fn launch_profile_session_cmp(left: &gwt_agent::Session, right: &gwt_agent::Session) -> Ordering {
    left.updated_at
        .cmp(&right.updated_at)
        .then_with(|| left.created_at.cmp(&right.created_at))
        .then_with(|| left.id.cmp(&right.id))
}

pub fn quick_start_entries_from_sessions(
    repo_path: &Path,
    branch_name: &str,
    sessions: &[gwt_agent::Session],
) -> Vec<QuickStartEntry> {
    let repo_scope = QuickStartRepoScope::new(repo_path);
    let sessions = sessions
        .iter()
        .filter(|session| session.branch == branch_name)
        .filter(|session| repo_scope.matches(session))
        .cloned()
        .map(|mut session| {
            session.worktree_path = repo_path.to_path_buf();
            session
        })
        .collect::<Vec<_>>();
    quick_start::collect_quick_start_entries_from_sessions(repo_path, branch_name, sessions)
}

fn previous_profile_from_session(session: gwt_agent::Session) -> LaunchWizardPreviousProfile {
    let fast_mode = session.fast_mode_enabled();
    let codex_speed = session.codex_speed();
    let hermes = hermes_preferences_from_session(&session);
    // A model of another company runs only with that company's key, and the
    // next start names no account yet (tools-and-accounts FR-044).
    let on_a_key = crate::execution_environments::companies::company_of_session(&session);
    LaunchWizardPreviousProfile {
        agent_id: session.agent_id.command().to_string(),
        model: session.model.filter(|_| on_a_key.is_none()),
        reasoning: session.reasoning_level,
        session_mode: session.session_mode,
        skip_permissions: session.skip_permissions,
        fast_mode,
        codex_speed,
        runtime_target: session.runtime_target,
        docker_service: session.docker_service,
        docker_lifecycle_intent: session.docker_lifecycle_intent,
        windows_shell: session.windows_shell,
        hermes,
    }
}

/// Issue #3863 AC-7: Hermes-specific launch values are persisted only as the
/// session's `launch_args` (see `AgentLaunchBuilder::build_hermes_args`), so
/// read them back from the flag pairs. Non-Hermes sessions yield defaults.
fn hermes_preferences_from_session(session: &gwt_agent::Session) -> HermesLaunchPreferences {
    if session.agent_id != gwt_agent::AgentId::Hermes {
        return HermesLaunchPreferences::default();
    }
    let flag_value = |flag: &str| {
        session
            .launch_args
            .windows(2)
            .find(|pair| pair[0] == flag)
            .map(|pair| pair[1].clone())
            .filter(|value| !value.trim().is_empty())
    };
    HermesLaunchPreferences {
        provider: flag_value("--provider"),
        profile: flag_value("--profile"),
        toolsets: flag_value("--toolsets"),
        skills: flag_value("--skills"),
        max_turns: flag_value("--max-turns"),
    }
}

struct LaunchProfileRepoScope<'a> {
    repo_path: &'a Path,
    repo_hash: Option<String>,
    repo_root: OnceLock<Option<PathBuf>>,
    canonical_repo_path: Option<PathBuf>,
    /// Whether each worktree path names `repo_path`.
    same_paths: RefCell<HashMap<PathBuf, bool>>,
    session_root_cache: RefCell<HashMap<PathBuf, Option<PathBuf>>>,
}

impl<'a> LaunchProfileRepoScope<'a> {
    fn new(repo_path: &'a Path) -> Self {
        Self {
            repo_path,
            repo_hash: repo_hash_for_existing_path(repo_path),
            repo_root: OnceLock::new(),
            canonical_repo_path: std::fs::canonicalize(repo_path).ok(),
            same_paths: RefCell::new(HashMap::new()),
            session_root_cache: RefCell::new(HashMap::new()),
        }
    }

    fn matches(&self, session: &gwt_agent::Session) -> bool {
        let session_worktree_path = &session.worktree_path;
        let same_repository = self
            .repo_hash
            .as_deref()
            .zip(session.repo_hash.as_deref())
            .map(|(current, recorded)| current == recorded);
        if same_repository == Some(true) || self.is_repo_path(session_worktree_path) {
            return true;
        }
        if same_repository.is_some() {
            return false;
        }

        if !session_worktree_path.exists() {
            return false;
        }

        let Some(repo_root) = self.repo_root() else {
            return false;
        };
        let Some(session_root) = self.session_main_worktree_root(session_worktree_path) else {
            return false;
        };
        same_path_or_exact(repo_root, &session_root)
    }

    fn is_repo_path(&self, path: &Path) -> bool {
        if path == self.repo_path {
            return true;
        }
        if let Some(same) = self.same_paths.borrow().get(path) {
            return *same;
        }
        let same = self.canonical_repo_path.is_some()
            && std::fs::canonicalize(path).ok() == self.canonical_repo_path;
        self.same_paths
            .borrow_mut()
            .insert(path.to_path_buf(), same);
        same
    }

    fn repo_root(&self) -> Option<&Path> {
        self.repo_root
            .get_or_init(|| gwt_git::worktree::main_worktree_root(self.repo_path).ok())
            .as_deref()
    }

    fn session_main_worktree_root(&self, path: &Path) -> Option<PathBuf> {
        if let Some(cached) = self.session_root_cache.borrow().get(path) {
            return cached.clone();
        }

        let root = gwt_git::worktree::main_worktree_root(path).ok();
        self.session_root_cache
            .borrow_mut()
            .insert(path.to_path_buf(), root.clone());
        root
    }
}

struct QuickStartRepoScope<'a> {
    repo_path: &'a Path,
    canonical: Option<PathBuf>,
    repo_hash: Option<String>,
    repo_root: OnceLock<Option<PathBuf>>,
}

impl<'a> QuickStartRepoScope<'a> {
    fn new(repo_path: &'a Path) -> Self {
        Self {
            repo_path,
            canonical: repo_path.canonicalize().ok(),
            repo_hash: repo_hash_for_existing_path(repo_path),
            repo_root: OnceLock::new(),
        }
    }

    fn matches(&self, session: &gwt_agent::Session) -> bool {
        let candidate = &session.worktree_path;
        if candidate == self.repo_path {
            return true;
        }
        if let (Some(expected), Ok(candidate)) = (self.canonical.as_ref(), candidate.canonicalize())
        {
            if candidate == *expected {
                return true;
            }
        }
        if matches!(
            (self.repo_hash.as_deref(), session.repo_hash.as_deref()),
            (Some(current), Some(session_hash)) if current == session_hash
        ) {
            return true;
        }

        if !candidate.exists() {
            return false;
        }

        let Some(repo_root) = self.repo_root() else {
            return false;
        };
        let Ok(candidate_root) = gwt_git::worktree::main_worktree_root(candidate) else {
            return false;
        };
        same_path_or_exact(repo_root, &candidate_root)
    }

    fn repo_root(&self) -> Option<&Path> {
        self.repo_root
            .get_or_init(|| gwt_git::worktree::main_worktree_root(self.repo_path).ok())
            .as_deref()
    }
}

fn repo_hash_for_existing_path(path: &Path) -> Option<String> {
    gwt_core::repo_hash::detect_repo_hash(path)
        .or_else(|| {
            gwt_git::worktree::main_worktree_root(path)
                .ok()
                .and_then(|root| gwt_core::repo_hash::detect_repo_hash(&root))
        })
        .map(|hash| hash.as_str().to_string())
}

fn same_path_or_exact(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }

    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

#[cfg(test)]
mod tests {

    use tempfile::tempdir;

    use super::super::test_support::*;
    use super::super::*;
    use super::*;

    #[test]
    fn agent_settings_override_session_defaults_without_changing_runtime() {
        let profile = |value| -> LaunchWizardPreviousProfile {
            serde_json::from_value::<crate::SchedulerLaunchProfile>(value)
                .unwrap()
                .into()
        };
        let previous = profile(
            serde_json::json!({"agent_id":"codex", "model":"gpt-6.1-sol", "reasoning":"low", "runtime_target":"Docker", "docker_service":"dev"}),
        );
        let defaults = profile(
            serde_json::json!({"agent_id":"codex", "model":"gpt-6-astra", "reasoning":"high", "codex_speed":"ultrafast"}),
        );
        let ignored = profile(serde_json::json!({"agent_id":"codex", "model":"ignored"}));
        let merged = LaunchWizardPreviousProfiles::from_profile(Some(previous))
            .with_agent_defaults([defaults, ignored]);
        let restored = merged.profile_for("codex").unwrap();
        assert_eq!(restored.model.as_deref(), Some("gpt-6-astra"));
        assert_eq!(restored.reasoning.as_deref(), Some("high"));
        assert_eq!(restored.codex_speed, gwt_agent::CodexSpeed::Ultrafast);
        assert_eq!(
            restored.runtime_target,
            gwt_agent::LaunchRuntimeTarget::Docker
        );
        assert_eq!(restored.docker_service.as_deref(), Some("dev"));
    }

    #[test]
    fn load_previous_launch_profile_uses_latest_session_for_repo_without_reusing_branch() {
        let dir = tempdir().expect("tempdir");
        let worktree = dir.path().join("repo");
        std::fs::create_dir_all(&worktree).expect("repo dir");
        let mut older = sample_session_record(
            "feature/old",
            &worktree,
            gwt_agent::AgentId::ClaudeCode,
            gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 4, 14, 9, 0, 0).unwrap(),
            None,
        );
        older.session_mode = gwt_agent::SessionMode::Normal;
        older.save(dir.path()).expect("save older session");

        let mut newer = sample_session_record(
            "feature/previous",
            &worktree,
            gwt_agent::AgentId::Codex,
            gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 4, 14, 10, 0, 0).unwrap(),
            Some("resume-ignored"),
        );
        newer.tool_version = Some("0.110.0".to_string());
        newer.model = Some("gpt-6-luna".to_string());
        newer.reasoning_level = Some("high".to_string());
        newer.session_mode = gwt_agent::SessionMode::Continue;
        newer.runtime_target = gwt_agent::LaunchRuntimeTarget::Docker;
        newer.docker_service = Some("gwt".to_string());
        newer.docker_lifecycle_intent = gwt_agent::DockerLifecycleIntent::Restart;
        newer.save(dir.path()).expect("save newer session");

        // Issue #4660 AC-6: a retired built-in record must not prevent the
        // loader from retaining valid sessions or selecting their profile.
        let retired = sample_session_record(
            "feature/retired",
            &worktree,
            gwt_agent::AgentId::Codex,
            gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 4, 14, 11, 0, 0).unwrap(),
            None,
        );
        let retired_toml = toml::to_string(&retired)
            .expect("serialize retired session fixture")
            .replace("type = \"Codex\"", "type = \"Gemini\"");
        std::fs::write(dir.path().join("retired-gemini.toml"), retired_toml)
            .expect("write legacy Gemini session");
        let sessions = load_launch_sessions(dir.path());
        assert_eq!(sessions.len(), 2);
        assert!(sessions.iter().any(|session| session.id == older.id));
        assert!(sessions.iter().any(|session| session.id == newer.id));

        let profile =
            load_previous_launch_profile(&worktree, dir.path()).expect("previous profile");

        assert_eq!(profile.agent_id, "codex");
        assert_eq!(profile.model.as_deref(), Some("gpt-6-luna"));
        assert_eq!(profile.reasoning.as_deref(), Some("high"));
        assert_eq!(profile.session_mode, gwt_agent::SessionMode::Continue);
        assert_eq!(
            profile.runtime_target,
            gwt_agent::LaunchRuntimeTarget::Docker
        );
        assert_eq!(profile.docker_service.as_deref(), Some("gwt"));
    }

    // Issue #3863 AC-7: Hermes-specific values are persisted only as
    // `launch_args`; the previous profile reads them back so the wizard can
    // restore provider / profile / toolsets / skills / max turns.
    #[test]
    fn previous_profile_restores_hermes_options_from_launch_args() {
        let dir = tempdir().expect("tempdir");
        let worktree = dir.path().join("repo");
        std::fs::create_dir_all(&worktree).expect("repo dir");
        let mut hermes = sample_session_record(
            "feature/hermes",
            &worktree,
            gwt_agent::AgentId::Hermes,
            gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 9, 1, 10, 0, 0).unwrap(),
            None,
        );
        hermes.launch_args = [
            "chat",
            "--accept-hooks",
            "--pass-session-id",
            "--provider",
            "ollama-launch",
            "--model",
            "qwen3.5",
            "--profile",
            "concise",
            "--toolsets",
            "terminal,web",
            "--skills",
            "github",
            "--max-turns",
            "40",
            "--safe-mode",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();

        let profiles = previous_launch_profiles_from_sessions(std::slice::from_ref(&hermes));
        let profile = profiles.profile_for("hermes").expect("hermes profile");
        assert_eq!(profile.hermes.provider.as_deref(), Some("ollama-launch"));
        assert_eq!(profile.hermes.profile.as_deref(), Some("concise"));
        assert_eq!(profile.hermes.toolsets.as_deref(), Some("terminal,web"));
        assert_eq!(profile.hermes.skills.as_deref(), Some("github"));
        assert_eq!(profile.hermes.max_turns.as_deref(), Some("40"));

        // Non-Hermes sessions never carry Hermes values, even with look-alike args.
        let mut codex = sample_session_record(
            "feature/codex",
            &worktree,
            gwt_agent::AgentId::Codex,
            gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 9, 1, 11, 0, 0).unwrap(),
            None,
        );
        codex.launch_args = vec!["--profile".to_string(), "work".to_string()];
        let profiles = previous_launch_profiles_from_sessions(std::slice::from_ref(&codex));
        let profile = profiles.profile_for("codex").expect("codex profile");
        assert_eq!(profile.hermes, HermesLaunchPreferences::default());
    }

    #[test]
    fn previous_launch_profile_tie_breaks_equal_timestamps_by_session_id() {
        let dir = tempdir().expect("tempdir");
        let worktree = dir.path().join("repo");
        std::fs::create_dir_all(&worktree).expect("repo dir");
        let timestamp =
            gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 4, 14, 10, 0, 0).unwrap();
        let mut lower_id = sample_session_record(
            "feature/lower",
            &worktree,
            gwt_agent::AgentId::Codex,
            timestamp,
            None,
        );
        lower_id.id = "session-a".to_string();
        lower_id.model = Some("gpt-5.6-luna".to_string());
        let mut higher_id = sample_session_record(
            "feature/higher",
            &worktree,
            gwt_agent::AgentId::Codex,
            timestamp,
            None,
        );
        higher_id.id = "session-b".to_string();
        higher_id.model = Some("gpt-6-luna".to_string());

        let profile = previous_launch_profile_from_sessions(
            &worktree,
            &[higher_id.clone(), lower_id.clone()],
        )
        .expect("profile");
        assert_eq!(profile.model.as_deref(), Some("gpt-6-luna"));

        let profile = previous_launch_profile_from_sessions(&worktree, &[lower_id, higher_id])
            .expect("profile");
        assert_eq!(profile.model.as_deref(), Some("gpt-6-luna"));
    }

    /// Issue #8121: a machine keeps tens of thousands of Sessions, so paths are
    /// compared only for a Session that would become the latest one.
    #[test]
    fn repo_profile_is_the_latest_of_this_folder_in_any_order() {
        let dir = tempdir().expect("tempdir");
        let here = dir.path().join("here");
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir_all(&here).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        // The same folder under another spelling.
        let here_again = elsewhere.join("..").join("here");
        let session = |id: &str, worktree: &Path, seconds: u32| {
            let at = gwt_core::timestamp::UtcTimestamp::parse_rfc3339(&format!(
                "2026-01-01T00:00:0{seconds}Z"
            ))
            .unwrap();
            let mut session =
                sample_session_record("feature/x", worktree, gwt_agent::AgentId::Codex, at, None);
            session.id = id.to_string();
            session.model = Some(id.to_string());
            session
        };
        let mut sessions = vec![
            session("old", &here, 1),
            session("latest-here", &here_again, 5),
            session("middle", &here, 3),
            session("newer-elsewhere", &elsewhere, 8),
            session("gone", &dir.path().join("deleted"), 9),
        ];
        for _ in 0..sessions.len() {
            sessions.rotate_left(1);
            let profile = previous_launch_profile_from_sessions(&here, &sessions).unwrap();
            assert_eq!(profile.model.as_deref(), Some("latest-here"));
        }
        sessions.reverse();
        let profile = previous_launch_profile_from_sessions(&here, &sessions).unwrap();
        assert_eq!(profile.model.as_deref(), Some("latest-here"));
    }

    #[test]
    fn agent_preferences_restore_selected_agent_when_latest_session_is_other_agent() {
        let current_repo = PathBuf::from("/tmp/current-repo");
        let codex_repo = PathBuf::from("/tmp/codex-repo");
        let claude_repo = PathBuf::from("/tmp/claude-repo");
        let mut codex = sample_session_record(
            "feature/codex",
            &codex_repo,
            gwt_agent::AgentId::Codex,
            gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 5, 10, 9, 0, 0).unwrap(),
            None,
        );
        codex.model = Some("gpt-6-luna".to_string());
        codex.reasoning_level = Some("xhigh".to_string());
        codex.tool_version = Some("0.110.0".to_string());
        codex.session_mode = gwt_agent::SessionMode::Continue;
        codex.skip_permissions = true;
        codex.codex_fast_mode = true;

        let mut claude = sample_session_record(
            "feature/claude",
            &claude_repo,
            gwt_agent::AgentId::ClaudeCode,
            gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 5, 10, 10, 0, 0).unwrap(),
            None,
        );
        claude.model = Some("sonnet".to_string());
        claude.reasoning_level = Some("low".to_string());
        claude.skip_permissions = false;
        claude.codex_fast_mode = false;

        let mut ctx = context(branch("feature/current"), "feature/current");
        ctx.worktree_path = Some(current_repo.clone());
        ctx.quick_start_root = current_repo.clone();
        let profiles = previous_launch_profiles_from_sessions(&[codex, claude]);
        let mut state = LaunchWizardState::open_with_previous_profiles(
            ctx,
            sample_agent_options(),
            Vec::new(),
            profiles,
        );

        assert_eq!(state.view().selected_agent_id, "claude");

        state.apply(LaunchWizardAction::SetAgent {
            agent_id: "codex".to_string(),
        });
        let view = state.view();

        assert_eq!(view.branch_name, "feature/current");
        assert_eq!(view.selected_agent_id, "codex");
        assert_eq!(view.selected_model, "gpt-6-luna");
        assert_eq!(view.selected_reasoning, "xhigh");
        assert_eq!(view.selected_execution_mode, "continue");
        // L2 uses fixed launch choices after restoring the saved agent profile.
        assert!(
            view.skip_permissions,
            "a Continue launch uses Skip Permissions"
        );
        // L2 exposes the fixed values without launch-choice controls.
        assert!(!view.show_skip_permissions);
        assert!(!view.fast_mode);

        let config = state.build_launch_config().expect("launch config");
        assert_eq!(config.branch.as_deref(), Some("feature/current"));
        assert_eq!(config.session_mode, gwt_agent::SessionMode::Continue);
        assert_eq!(config.reasoning_level.as_deref(), Some("xhigh"));
        assert!(!config.codex_fast_mode);
        assert!(
            config.skip_permissions,
            "a Continue launch uses Skip Permissions"
        );
        assert_eq!(config.working_dir.as_deref(), Some(current_repo.as_path()));
    }

    /// launch-wizard FR-193: where one start ran because a person said so for
    /// that start is not where the project runs.
    #[test]
    fn a_place_chosen_for_one_start_is_not_where_the_project_last_ran() {
        let repo = Path::new("/tmp/once-repo");
        let at = |hour| {
            gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 12, 27, hour, 0, 0).unwrap()
        };
        let session = |branch: &str, hour, target| {
            let mut session =
                sample_session_record(branch, repo, gwt_agent::AgentId::Codex, at(hour), None);
            session.runtime_target = target;
            session
        };
        let usual = session("work/issue-1", 1, gwt_agent::LaunchRuntimeTarget::Docker);
        let mut once = session("work/issue-2", 2, gwt_agent::LaunchRuntimeTarget::Host);
        let last = |sessions: &[gwt_agent::Session]| {
            previous_launch_profile_from_sessions(repo, sessions)
                .unwrap()
                .runtime_target
        };
        assert_eq!(
            last(&[usual.clone(), once.clone()]),
            gwt_agent::LaunchRuntimeTarget::Host
        );
        once.place_once = true;
        assert_eq!(
            previous_launch_profiles_from_sessions(&[usual.clone(), once.clone()])
                .preferred_profile()
                .map(|profile| profile.runtime_target),
            Some(gwt_agent::LaunchRuntimeTarget::Docker)
        );
        assert_eq!(last(&[usual, once]), gwt_agent::LaunchRuntimeTarget::Docker);
    }

    #[test]
    fn agent_preferences_do_not_restore_project_runtime_settings() {
        let mut ctx = context(branch("feature/current"), "feature/current");
        ctx.quick_start_root = PathBuf::from("/tmp/current-repo");
        ctx.worktree_path = Some(PathBuf::from("/tmp/current-repo"));
        ctx.docker_context = Some(DockerWizardContext {
            services: vec!["api".to_string()],
            suggested_service: Some("api".to_string()),
        });
        ctx.docker_service_status = gwt_docker::ComposeServiceStatus::Stopped;

        let mut codex = sample_session_record(
            "feature/codex",
            Path::new("/tmp/other-repo"),
            gwt_agent::AgentId::Codex,
            gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 5, 10, 9, 0, 0).unwrap(),
            None,
        );
        codex.model = Some("gpt-6-luna".to_string());
        codex.reasoning_level = Some("xhigh".to_string());
        codex.tool_version = Some("0.110.0".to_string());
        codex.session_mode = gwt_agent::SessionMode::Continue;
        codex.skip_permissions = true;
        codex.codex_fast_mode = true;
        codex.runtime_target = gwt_agent::LaunchRuntimeTarget::Docker;
        codex.docker_service = Some("worker".to_string());
        codex.docker_lifecycle_intent = gwt_agent::DockerLifecycleIntent::Restart;
        codex.windows_shell = Some(gwt_agent::WindowsShellKind::PowerShell7);

        let state = LaunchWizardState::open_with_previous_profiles(
            ctx,
            sample_agent_options(),
            Vec::new(),
            previous_launch_profiles_from_sessions(&[codex]),
        );
        let view = state.view();

        assert_eq!(view.selected_agent_id, "codex");
        assert_eq!(view.selected_model, "gpt-6-luna");
        assert_eq!(view.selected_reasoning, "xhigh");
        assert_eq!(view.selected_execution_mode, "continue");
        // Issue #3462: the restored preference is advertised on Continue.
        assert!(view.skip_permissions);
        // L2 exposes the fixed values without launch-choice controls.
        assert!(!view.show_skip_permissions);
        assert!(!view.fast_mode);
        assert_eq!(view.selected_runtime_target, "docker");
        assert_eq!(view.selected_docker_service.as_deref(), Some("api"));
        assert_eq!(view.selected_docker_lifecycle, "start");
        assert_ne!(view.selected_docker_service.as_deref(), Some("worker"));
        assert_ne!(view.selected_docker_lifecycle, "restart");
    }

    #[test]
    fn load_previous_launch_profile_matches_deleted_worktree_by_persisted_repo_hash() {
        let dir = tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        let origin = "https://github.com/example/project.git";
        init_repo_with_origin(&repo, origin);
        let removed_worktree = dir.path().join("removed-worktree");
        let mut session = sample_session_record(
            "feature/removed",
            &removed_worktree,
            gwt_agent::AgentId::Codex,
            gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 4, 14, 10, 0, 0).unwrap(),
            None,
        );
        session.repo_hash = Some(
            gwt_core::repo_hash::compute_repo_hash(origin)
                .as_str()
                .to_string(),
        );
        session
            .save(dir.path())
            .expect("save removed worktree session");

        let profile = load_previous_launch_profile(&repo, dir.path())
            .expect("profile should match persisted repo identity");

        assert_eq!(profile.agent_id, "codex");
    }

    #[test]
    fn quick_start_entries_match_deleted_worktree_by_persisted_repo_hash() {
        let dir = tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        let origin = "https://github.com/example/project.git";
        init_repo_with_origin(&repo, origin);
        let removed_worktree = dir.path().join("removed-worktree");
        let mut session = sample_session_record(
            "feature/gui",
            &removed_worktree,
            gwt_agent::AgentId::Codex,
            gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 4, 14, 10, 0, 0).unwrap(),
            Some("native-session"),
        );
        session.repo_hash = Some(
            gwt_core::repo_hash::compute_repo_hash(origin)
                .as_str()
                .to_string(),
        );

        let entries = quick_start_entries_from_sessions(&repo, "feature/gui", &[session]);

        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].resume_session_id.as_deref(),
            Some("native-session")
        );
    }

    #[test]
    fn previous_launch_profile_treats_mismatched_repo_hash_as_authoritative() {
        let dir = tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        init_repo_with_origin(&repo, "https://github.com/example/project.git");
        let nested_path = repo.join("nested");
        std::fs::create_dir_all(&nested_path).expect("nested dir");

        let mut session = sample_session_record(
            "feature/wrong-repo",
            &nested_path,
            gwt_agent::AgentId::Codex,
            gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 5, 22, 10, 0, 0).unwrap(),
            None,
        );
        session.repo_hash = Some(
            gwt_core::repo_hash::compute_repo_hash("https://github.com/example/other.git")
                .as_str()
                .to_string(),
        );

        assert!(
            previous_launch_profile_from_sessions(&repo, &[session]).is_none(),
            "repo_hash mismatch must not fall back to legacy root matching"
        );
    }

    #[test]
    fn quick_start_entries_match_sibling_worktree_without_persisted_repo_hash() {
        let dir = tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        let worktree = dir.path().join("repo-work");
        let origin = "https://github.com/example/project.git";
        init_repo_with_origin(&repo, origin);
        std::fs::write(repo.join("README.md"), "# project\n").expect("write readme");
        let status = gwt_core::process::hidden_command("git")
            .args(["add", "README.md"])
            .current_dir(&repo)
            .status()
            .expect("git add");
        assert!(status.success(), "git add failed");
        let status = gwt_core::process::hidden_command("git")
            .args([
                "-c",
                "user.name=Test User",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-m",
                "initial",
            ])
            .current_dir(&repo)
            .status()
            .expect("git commit");
        assert!(status.success(), "git commit failed");
        let worktree_arg = worktree.to_str().expect("worktree path");
        let status = gwt_core::process::hidden_command("git")
            .args(["worktree", "add", "-b", "feature/gui", worktree_arg])
            .current_dir(&repo)
            .status()
            .expect("git worktree add");
        assert!(status.success(), "git worktree add failed");
        let mut session = sample_session_record(
            "feature/gui",
            &worktree,
            gwt_agent::AgentId::Codex,
            gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 4, 14, 10, 0, 0).unwrap(),
            Some("native-session"),
        );
        session.repo_hash = None;

        let entries = quick_start_entries_from_sessions(&repo, "feature/gui", &[session]);

        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].resume_session_id.as_deref(),
            Some("native-session")
        );
    }

    #[test]
    fn open_and_quick_start_helpers_cover_real_sessions_and_errors() {
        let dir = tempdir().expect("tempdir");
        let worktree = dir.path().join("repo");
        std::fs::create_dir_all(&worktree).expect("repo dir");
        sample_session(
            dir.path(),
            "feature/gui",
            &worktree,
            gwt_agent::AgentId::Codex,
            gwt_core::timestamp::UtcTimestamp::from_ymd_and_hms(2026, 4, 14, 11, 0, 0).unwrap(),
            "resume-1",
        );

        let mut ctx = context(branch("origin/feature/gui"), "feature/gui");
        ctx.quick_start_root = worktree;
        let state = LaunchWizardState::open(ctx, dir.path());

        assert_eq!(state.step, LaunchWizardStep::QuickStart);
        assert_eq!(state.quick_start_entries.len(), 1);
        assert!(state.quick_start_entries[0].can_reuse());
        assert_eq!(
            state.quick_start_entries[0].reuse_action_label(),
            Some("Resume")
        );
        assert!(matches!(
            state.quick_start_actions().as_slice(),
            [
                QuickStartAction::ReuseEntry { index: 0 },
                QuickStartAction::StartNewEntry { index: 0 },
                QuickStartAction::ChooseDifferent
            ]
        ));
        assert!(matches!(
            state.selected_quick_start_action(),
            QuickStartAction::ReuseEntry { index: 0 }
        ));
        assert_eq!(
            state
                .selected_quick_start_entry()
                .map(|entry| entry.agent_id.as_str()),
            Some("codex")
        );
        assert_eq!(
            state.view().quick_start_entries[0]
                .reuse_action_label
                .as_deref(),
            Some("Resume")
        );

        let mut loading = LaunchWizardState::open_loading(
            context(branch("feature/gui"), "feature/gui"),
            Vec::new(),
        );
        loading.set_hydration_error("network failed".to_string());
        assert!(!loading.is_hydrating);
        assert_eq!(loading.hydration_error.as_deref(), Some("network failed"));

        let mut resumable = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            state.quick_start_entries,
        );
        resumable.apply(LaunchWizardAction::ApplyQuickStart {
            index: 0,
            mode: QuickStartLaunchMode::Resume,
        });
        assert!(matches!(
            resumable.completion.as_ref(),
            Some(LaunchWizardCompletion::Launch(config))
                if matches!(
                    config.as_ref(),
                    LaunchWizardLaunchRequest::Agent(config)
                        if config.resume_session_id.as_deref() == Some("resume-1")
                )
        ));

        let mut missing = LaunchWizardState::open_with(
            context(branch("feature/gui"), "feature/gui"),
            sample_agent_options(),
            vec![quick_start_entry(
                "session-2",
                "codex",
                None,
                None,
                gwt_agent::LaunchRuntimeTarget::Host,
                None,
            )],
        );
        missing.apply(LaunchWizardAction::ApplyQuickStart {
            index: 0,
            mode: QuickStartLaunchMode::Resume,
        });
        assert_eq!(
            missing.error.as_deref(),
            Some("No saved session is available")
        );
    }
}
