//! Session recovery owned by the fixed project runtime.
use std::{collections::HashSet, path::{Path,PathBuf}};
use crate as gwt;
use super::continuation::ActiveOwnerLiveness;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartupRecoveryRequest {
    pub project_root: PathBuf,
    pub restore_session_ids: Vec<String>,
}
impl super::owner::ProjectRuntime {
    pub(super) fn prepare_restore_launch(&mut self, pane_id: &str, root: &Path, hint: Option<super::owner::RestoreLaunchHint>, config: &mut gwt_agent::LaunchConfig) -> Result<(), String> {
        let Some(hint) = hint else { return Ok(()); };
        if !self.owns_project_root(root) { return Err("restore belongs to another project".into()); }
        gwt_agent::validate_session_id_path_component(&hint.source_session_id)?;
        let source = gwt_agent::Session::load(&self.sessions_dir.join(format!("{}.toml", hint.source_session_id))).map_err(|error| error.to_string())?;
        if source.id != hint.source_session_id || !session_belongs_to_project(&source, &self.project_key)
            || source.agent_id != config.agent_id
            || source.runtime_target != config.runtime_target
            || source.linked_issue_number != config.linked_issue_number
            || config.session_mode != gwt_agent::SessionMode::Resume
            || source.exact_resume_session_id().is_none()
            || source.exact_resume_session_id() != config.resume_session_id.as_deref()
            || config.working_dir.as_deref().is_some_and(|path| !super::paths::same_worktree_path(path, &source.worktree_path))
            || config.predecessor_session_id.as_ref().is_some_and(|id| id != &source.id)
            || self.active_agent_sessions.values().any(|active| active.session_id == source.id)
        { return Err("restore input does not match its current source Session".into()); }
        config.working_dir = Some(source.worktree_path.clone());
        config.predecessor_session_id = Some(source.id.clone());
        config.launch_route = match hint.mode {
            super::owner::RestoreLaunchMode::Automatic => source.launch_route,
            super::owner::RestoreLaunchMode::UserRequested => gwt_agent::LaunchRoute::Manual,
        };
        self.restore_sources.insert(pane_id.into(), (source, hint.mode));
        Ok(())
    }

    pub(super) fn complete_restore_source(&mut self, pane_id: &str) -> Result<(), String> {
        let Some((source, _)) = self.restore_sources.get(pane_id) else { return Ok(()); };
        let mut stopped = source.clone();
        stopped.update_status(gwt_agent::AgentStatus::Stopped);
        stopped.restore_window_on_startup = false;
        if !stopped.save_if_unchanged(&self.sessions_dir, source).map_err(|error| error.to_string())? {
            return Err("restore source changed before launch registration".into());
        }
        Ok(())
    }
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StartupGenerationReaperSummary {
    pub inspected: usize,
    pub reaped: usize,
    pub replayed: usize,
    pub protected: usize,
    pub unchanged: usize,
    pub failures: usize,
}

fn durable_holder_admits_exact_stage(sessions_dir: &Path, session_id: &str) -> bool {
    matches!(
        gwt_agent::inspect_session_path(&sessions_dir.join(format!("{session_id}.toml"))),
        gwt_agent::SessionPathState::Present(_)
    )
}

/// How the reaper reports owner ledgers it cannot inspect.
///
/// Startup reports each one once at `warn`; the scan cadence would repeat the
/// same permanent set (owners whose worktree was deleted) every tick, so it
/// reports them at `debug` and lets the summary count carry the signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenerationReaperFailureLog {
    Warn,
    Debug,
}

pub fn reap_defunct_active_generations(
    sessions_dir: &Path,
    worktrees: &[PathBuf],
    protected_exact_sessions: &[gwt_agent::SessionExecutionIdentity],
    protected_unknown_session_ids: &HashSet<String>,
    failure_log: GenerationReaperFailureLog,
) -> StartupGenerationReaperSummary {
    let started_at = std::time::Instant::now();
    let scan = gwt::cli::execution_state::inspect_startup_active_generation_ledgers(worktrees);
    let mut summary = StartupGenerationReaperSummary {
        failures: scan.failures.len(),
        ..StartupGenerationReaperSummary::default()
    };
    for failure in &scan.failures {
        match failure_log {
            GenerationReaperFailureLog::Warn => tracing::warn!(
                path = %failure.path.display(),
                error = %failure.message,
                "startup Active generation owner inspection failed closed"
            ),
            GenerationReaperFailureLog::Debug => tracing::debug!(
                path = %failure.path.display(),
                error = %failure.message,
                "scan Active generation owner inspection failed closed"
            ),
        }
    }

    let liveness_by_session = super::continuation::classify_nonlocal_active_owner_liveness_batch_at(
        sessions_dir,
        scan.candidates
            .iter()
            .filter(|candidate| candidate.replay_operation_id.is_none())
            .map(|candidate| candidate.session_id.as_str()),
    );

    for candidate in scan.candidates {
        summary.inspected += 1;
        if candidate.replay_operation_id.is_some() {
            match gwt::cli::execution_state::repair_startup_defunct_active_generation(&candidate) {
                Ok(gwt::cli::execution_state::StartupActiveGenerationReapOutcome::Replayed) => {
                    summary.replayed += 1;
                }
                Ok(_) => {
                    summary.unchanged += 1;
                }
                Err(error) => {
                    summary.failures += 1;
                    tracing::warn!(
                        owner_kind = candidate.owner.kind.as_str(),
                        owner_number = candidate.owner.number,
                        generation_id = %candidate.generation_id,
                        %error,
                        "startup Active generation replay failed closed"
                    );
                }
            }
            continue;
        }
        if protected_unknown_session_ids.contains(&candidate.session_id) {
            summary.protected += 1;
            continue;
        }
        let liveness = liveness_by_session
            .get(&candidate.session_id)
            .copied()
            .unwrap_or(ActiveOwnerLiveness::Unknown);
        // Issue #3934: the coarse prefilter only decides what is worth the
        // exact revalidation below; it must not be the reason a holder is
        // never looked at. It reports `Unknown` for a durably Idle Session,
        // which is exactly the state a closed agent window leaves behind,
        // so admit every durable state the exact stage is allowed to
        // reclaim and let that stage make the decision.
        if !matches!(liveness, ActiveOwnerLiveness::Stale(_))
            && !durable_holder_admits_exact_stage(sessions_dir, &candidate.session_id)
        {
            summary.unchanged += 1;
            continue;
        }
        let exact_holder = match gwt::cli::execution_state::startup_candidate_holder_identity(
            sessions_dir,
            &candidate,
        ) {
            Ok(Some(identity)) => identity,
            Ok(None) => {
                summary.unchanged += 1;
                continue;
            }
            Err(error) => {
                summary.failures += 1;
                tracing::warn!(
                    owner_kind = candidate.owner.kind.as_str(),
                    owner_number = candidate.owner.number,
                    generation_id = %candidate.generation_id,
                    %error,
                    "startup Active generation exact holder inspection failed closed"
                );
                continue;
            }
        };
        match gwt::cli::execution_state::reap_startup_defunct_active_generation(
            &candidate,
            sessions_dir,
            &exact_holder,
            protected_exact_sessions,
        ) {
            Ok(gwt::cli::execution_state::StartupActiveGenerationReapOutcome::Reaped) => {
                summary.reaped += 1;
            }
            Ok(gwt::cli::execution_state::StartupActiveGenerationReapOutcome::Replayed) => {
                summary.replayed += 1;
            }
            Ok(gwt::cli::execution_state::StartupActiveGenerationReapOutcome::Protected) => {
                summary.protected += 1;
            }
            Ok(gwt::cli::execution_state::StartupActiveGenerationReapOutcome::Unchanged) => {
                summary.unchanged += 1;
            }
            Err(error) => {
                summary.failures += 1;
                tracing::warn!(
                    owner_kind = candidate.owner.kind.as_str(),
                    owner_number = candidate.owner.number,
                    generation_id = %candidate.generation_id,
                    %error,
                    "startup Active generation reap failed closed"
                );
            }
        }
    }
    tracing::info!(
        inspected = summary.inspected,
        reaped = summary.reaped,
        replayed = summary.replayed,
        protected = summary.protected,
        unchanged = summary.unchanged,
        failures = summary.failures,
        roots_scanned = scan.roots_scanned,
        owners_inspected = scan.owners_inspected,
        duration_ms = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX),
        "startup Active generation reaper completed"
    );
    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn startup_recovery_mutates_only_the_fixed_project_sessions() {
        let _guard = gwt_core::test_support::env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let _home_env = gwt_core::test_support::ScopedEnvVar::set("HOME", home.path());
        let _profile = gwt_core::test_support::ScopedEnvVar::set("USERPROFILE", home.path());
        let sessions = home.path().join("sessions");
        let mut roots = Vec::new();
        for name in ["owned", "other"] {
            let root = home.path().join(name);
            std::fs::create_dir_all(&root).unwrap();
            for args in [vec!["init".to_string(), "-q".into()], vec!["remote".into(), "add".into(), "origin".into(), format!("https://github.com/example/{name}.git")]] {
                assert!(gwt_core::process::hidden_command("git").args(args).current_dir(&root).status().unwrap().success());
            }
            let mut session = gwt_agent::Session::new(&root, "main", gwt_agent::AgentId::Codex);
            session.id = name.into();
            session.project_state_root = Some(root.clone());
            session.record_hook_event("SessionStart");
            session.update_status(gwt_agent::AgentStatus::Running);
            session.save(&sessions).unwrap();
            roots.push(root);
        }
        let foreign_path = sessions.join("other.toml");
        let foreign_before = std::fs::read(&foreign_path).unwrap();
        let issuer = crate::agent_capability::AgentCapabilityIssuer::for_test(
            "http://127.0.0.1:45132/internal/hook-live", "ws://127.0.0.1:46242/ws", "ws://127.0.0.1:45132/internal/pane-ws");
        let (outbound, _events) = tokio::sync::mpsc::unbounded_channel();
        let owner = super::super::owner::ProjectRuntime::spawn(
            super::super::owner::ProjectRuntimeConfig { project_root:roots[0].clone(), sessions_dir:sessions.clone(), profile_config_path:home.path().join("profiles.toml") }, issuer, outbound).unwrap();
        let (reply, response) = tokio::sync::oneshot::channel();
        owner.sender.send(super::super::owner::ProjectRuntimeCommand::RecoverStartup { request:StartupRecoveryRequest { project_root:roots[0].clone(), restore_session_ids:vec!["owned".into()] }, reply }).unwrap();
        response.blocking_recv().unwrap().unwrap();
        assert_eq!(gwt_agent::Session::load(&sessions.join("owned.toml")).unwrap().status, gwt_agent::AgentStatus::Interrupted);
        assert_eq!(std::fs::read(&foreign_path).unwrap(), foreign_before, "another ProjectKey must remain byte-for-byte unchanged");
        let (reply, response) = tokio::sync::oneshot::channel();
        owner.sender.send(super::super::owner::ProjectRuntimeCommand::RecoverStartup { request:StartupRecoveryRequest { project_root:roots[0].clone(), restore_session_ids:vec!["other".into()] }, reply }).unwrap();
        assert!(response.blocking_recv().unwrap().is_err(), "GUI may not protect another project's Session");
        assert_eq!(std::fs::read(&foreign_path).unwrap(), foreign_before);
        owner.shutdown_and_wait().unwrap();
    }
}

fn session_belongs_to_project(session: &gwt_agent::Session, project_key: &gwt_core::repo_hash::ProjectKey) -> bool {
    session.repo_hash.as_deref().is_none_or(|hash| hash == project_key.as_str())
        && gwt_core::repo_hash::detect_repo_hash(session.project_state_root.as_deref().unwrap_or(&session.worktree_path)).as_ref() == Some(project_key)
}

pub(super) fn recover_startup(project_key: &gwt_core::repo_hash::ProjectKey, sessions_dir: &Path, active_sessions: &HashSet<String>, request: StartupRecoveryRequest) -> Result<(), String> {
    if gwt_core::repo_hash::detect_repo_hash(&request.project_root).as_ref() != Some(project_key) {
        return Err("startup recovery belongs to another project".into());
    }
    let mut protected_exact_sessions = Vec::new();
    let mut protected_unknown_session_ids = active_sessions.clone();
    // Validate the entire GUI selection before mutating any Session or ledger.
    // The GUI supplies only IDs; exact protection is derived here from storage.
    for id in &request.restore_session_ids {
        gwt_agent::validate_session_id_path_component(id)?;
        let session = gwt_agent::Session::load_and_migrate(&sessions_dir.join(format!("{id}.toml"))).map_err(|error| error.to_string())?;
        if session.id != *id || !session_belongs_to_project(&session, project_key) { return Err("restore selection does not match a Session in the fixed project".into()); }
        match gwt_agent::SessionExecutionIdentity::from_session(&session) {
            Ok(Some(identity)) => protected_exact_sessions.push(identity),
            Ok(None) | Err(_) => { protected_unknown_session_ids.insert(id.clone()); }
        }
    }
    if let Ok(entries) = std::fs::read_dir(sessions_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("toml") { continue; }
            let Some(id) = path.file_stem().and_then(|value| value.to_str()) else { continue; };
            if active_sessions.contains(id) { continue; }
            let Ok(session) = gwt_agent::Session::load_and_migrate(&path) else { continue; };
            if session.id != id || !session_belongs_to_project(&session, project_key) { continue; }
            // Keep the existing Session lease and lifecycle predicate, checking
            // scope again under that lease before the status write.
            let _ = gwt_agent::update_session_if_changed(sessions_dir, id, |session| {
                if session.id == id && session_belongs_to_project(session, project_key)
                    && !current_owner_has_live_child(sessions_dir, id)
                    && session.status != gwt_agent::AgentStatus::Interrupted
                    && session.worktree_path.exists()
                    && session.should_mark_interrupted_from_lifecycle()
                { session.update_status(gwt_agent::AgentStatus::Interrupted); }
                Ok(())
            });
        }
    }
    let worktrees = match crate::worktree_inventory::enumerate_worktrees(&request.project_root, None) {
        Ok(entries) => entries.into_iter().map(|entry| entry.path).filter(|path| gwt_core::repo_hash::detect_repo_hash(path).as_ref() == Some(project_key)).collect::<Vec<_>>(),
        Err(error) => { tracing::warn!(%error, "startup reaper inventory unavailable; retaining the fixed project root"); vec![request.project_root] }
    };
    reap_defunct_active_generations(sessions_dir, &worktrees, &protected_exact_sessions, &protected_unknown_session_ids, GenerationReaperFailureLog::Warn);
    Ok(())
}

fn current_owner_has_live_child(sessions_dir: &Path, session_id: &str) -> bool {
    let Ok(runtime) = gwt_agent::SessionRuntimeState::load(&gwt_agent::runtime_state_path(sessions_dir, session_id)) else { return false; };
    if runtime.host_started_at != crate::process::host_process_start_time(std::process::id()) { return false; }
    match (runtime.child_pid, runtime.child_started_at) {
        (Some(pid), Some(started)) => crate::process::is_host_process_alive(pid) && crate::process::host_process_start_time(pid) == Some(started),
        _ => false,
    }
}
