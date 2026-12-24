//! #8553: explicit project-local PM registration repair. The source Session
//! and any other project's registration are never written by this operation.

use super::*;
use crate::pm_registry::{self, PmRegistration};
use gwt_agent::Session;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PmRepairCandidate {
    pub session_id: String,
    pub agent_id: String,
    pub created_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PmRepairState {
    pub reason: Option<String>,
    pub candidates: Vec<PmRepairCandidate>,
    pub revision: String,
}

fn saved_session(sessions: &Path, id: &str) -> io::Result<Option<Session>> {
    if gwt_agent::validate_session_id_path_component(id).is_err() {
        return Ok(None);
    }
    match Session::load(&sessions.join(format!("{id}.toml"))) {
        Ok(session) => Ok((session.id == id).then_some(session)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

// A legacy PM may have run directly in this project's own checkout.
// Never infer ownership from the registration's Session id alone.
fn verify_registration(
    root: &Path,
    registration: &PmRegistration,
    saved: Option<&Session>,
) -> io::Result<()> {
    let key = gwt_core::paths::project_scope_hash(root);
    let canonical = normalized_pm_path(&gwt_core::paths::gwt_project_dir(&key).join("pm/worktree"));
    let registered = normalized_pm_path(Path::new(&registration.worktree_path));
    let legacy = registered == normalized_pm_path(root);
    if let Some(session) = saved {
        check_pm_owner(
            if legacy { &registered } else { &canonical },
            key.as_str(),
            session,
        )?;
        if session.id != registration.session_id
            || session.agent_id.command() != registration.agent_id
        {
            return Err(invalid(format!(
                "PM Session identity mismatch: expected session_id {} and agent_id {}.",
                registration.session_id, registration.agent_id
            )));
        }
    }
    if !legacy && registered != canonical {
        return Err(invalid(format!(
            "PM registration worktree_path expected {}.",
            canonical.display()
        )));
    }
    Ok(())
}

pub fn load_pm_for_restore(
    root: &Path,
    sessions: &Path,
    registration: &PmRegistration,
) -> io::Result<Option<Session>> {
    let id = &registration.session_id;
    gwt_agent::validate_session_id_path_component(id).map_err(invalid)?;
    let saved = match Session::load(&sessions.join(format!("{id}.toml"))) {
        Ok(session) => Some(session),
        // A file that is no Session has no conversation to protect either.
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::InvalidData
            ) =>
        {
            None
        }
        Err(error) => return Err(error),
    };
    verify_registration(root, registration, saved.as_ref())?;
    Ok(saved)
}

/// Hold the Session lease through the conditional registration write. A
/// concurrent repair or review must win even if the Session id is unchanged.
pub fn take_pm_for_restart(
    root: &Path,
    sessions: &Path,
    registration: &PmRegistration,
) -> io::Result<()> {
    let path = pm_registry::pm_prefs_path_for_repo_path(root);
    gwt_agent::with_session_path_lease(sessions, &registration.session_id, |state| {
        let saved = match state {
            gwt_agent::SessionPathState::Present(session) => Some(session),
            gwt_agent::SessionPathState::Missing => None,
            gwt_agent::SessionPathState::Error(error) => return Err(error),
        };
        verify_registration(root, registration, saved.as_deref())?;
        pm_registry::with_pm_prefs_snapshot(&path, |_| {
            pm_registry::write_repaired_pm_registration(&path, Some(registration), None, None)
        })
    })
}

fn candidate_member<'a>(
    key: &ProjectKey,
    registry: &'a Registry,
    session: &Session,
) -> Option<&'a str> {
    let identity = pm_session_identity(key, session).ok()?;
    if session.execution_binding.is_some()
        || session.review_dispatch
        || session.linked_issue_number.is_some()
        || session.exact_resume_session_id().is_none()
    {
        return None;
    }
    let member = match session.agent_member_id.as_deref() {
        Some(id) => id,
        None => {
            let proof = registry
                .pm_projects
                .get(key.as_str())?
                .legacy_sessions
                .get(&session.id)?;
            if proof.session_identity_sha256 != identity {
                return None;
            }
            &proof.member_id
        }
    };
    let member = registry
        .roster
        .as_ref()?
        .members
        .iter()
        .find(|m| m.agent_member_id == member)?;
    member
        .pm_eligible
        .then_some(member.agent_member_id.as_str())
}

struct Repair {
    state: PmRepairState,
    replacement: Option<PmRegistration>,
    stale_link: Option<String>,
    registry: Option<Registry>,
}

/// Sweep the ledger before acquiring writer locks. The cache discovers ids
/// only; the exact files are re-read when checking a proposed registration.
fn candidate_ids(project: &str, sessions: &Path) -> io::Result<BTreeSet<String>> {
    let ledger = match gwt_agent::session_ledger::load_sessions_shared(sessions) {
        Ok(ledger) => ledger,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error),
    };
    Ok(ledger
        .iter()
        .filter(|s| {
            s.repo_hash.as_deref().is_none_or(|k| k == project)
                && s.worktree_path.ends_with("pm/worktree")
        })
        .map(|s| s.id.clone())
        .collect())
}

fn inspect(
    key: &ProjectKey,
    sessions: &Path,
    prefs: &pm_registry::PmPrefs,
    ids: &BTreeSet<String>,
    selected: Option<&str>,
) -> io::Result<Repair> {
    let project = key.as_str();
    let review = pm_registry::pending_pm_review(&record_path(project))?;
    let current = prefs.registration.as_ref();
    let observed = current
        .map(|r| r.session_id.as_str())
        .or_else(|| review.as_ref()?.session_id.as_deref());
    let saved = observed
        .map(|id| saved_session(sessions, id))
        .transpose()?
        .flatten();
    let conflict = saved
        .as_ref()
        .and_then(|s| pm_session_identity(key, s).err());
    let stale_link = observed.filter(|_| saved.is_none() || conflict.is_some());
    let reason = match (current, saved.as_ref()) {
        (None, _) => review.as_ref().map(|r| r.reason.clone()),
        (Some(_), None) => Some("The registered PM Session is missing.".into()),
        (Some(_), Some(_)) if conflict.is_some() => conflict.map(|error| error.to_string()),
        (Some(reg), Some(s))
            if reg.agent_id != s.agent_id.command()
                || normalized_pm_path(Path::new(&reg.worktree_path))
                    != normalized_pm_path(&s.worktree_path) =>
        {
            Some(format!(
                "PM registration mismatch: expected agent_id {} and worktree_path {}.",
                s.agent_id.command(),
                s.worktree_path.display()
            ))
        }
        (Some(_), Some(_)) => {
            return Err(invalid(
                "This project already has a registered Project Manager.",
            ))
        }
    };
    let registry = load_proving(Mirrors::Only(project))?;
    if registry
        .as_ref()
        .is_some_and(|r| r.phase != RegistryPhase::Active)
    {
        return Err(invalid("Agent storage is not active."));
    }
    let mut candidates = Vec::new();
    let mut proofs = BTreeMap::new();
    let mut replacement = None;
    if let Some(registry) = &registry {
        for id in ids {
            let Some(s) = saved_session(sessions, id)? else {
                continue;
            };
            let Some(member) = candidate_member(key, registry, &s) else {
                continue;
            };
            if registry
                .project_assignments
                .get(project)
                .is_some_and(|assignments| {
                    assignments.iter().any(|(owner, a)| {
                        if a.role != AgentAssignmentRole::Pm {
                            return owner == member;
                        }
                        let bound = a.session_id.as_deref();
                        !(stale_link.is_some() && bound == stale_link
                            || owner == member && bound == Some(s.id.as_str()))
                    })
                })
            {
                continue;
            }
            let candidate = PmRepairCandidate {
                session_id: s.id.clone(),
                agent_id: s.agent_id.command().into(),
                created_at: s.created_at.to_rfc3339(),
            };
            if selected == Some(s.id.as_str()) {
                replacement = Some(PmRegistration {
                    session_id: s.id.clone(),
                    agent_id: candidate.agent_id.clone(),
                    worktree_path: s.worktree_path.to_string_lossy().into_owned(),
                    created_at: Some(candidate.created_at.clone()),
                    consecutive_crashes: 0,
                    next_not_before: None,
                });
            }
            proofs.insert(s.id.clone(), (member.to_owned(), s.agent_session_id));
            candidates.push(candidate);
        }
    }
    let agents = registry.as_ref().map(|r| ProjectAgents::of(r, project));
    let revision = fingerprint(
        &serde_json::to_string(&(
            project,
            current,
            &review,
            agents,
            &reason,
            &candidates,
            proofs,
        ))
        .map_err(io::Error::other)?,
    );
    Ok(Repair {
        state: PmRepairState {
            reason,
            candidates,
            revision,
        },
        stale_link: stale_link.map(str::to_owned),
        registry,
        replacement,
    })
}

pub fn pm_repair_state(root: &Path, sessions: &Path) -> io::Result<PmRepairState> {
    let key = gwt_core::paths::project_scope_hash(root);
    let prefs = pm_registry::load_pm_prefs(&record_path(key.as_str()))?;
    let ids = candidate_ids(key.as_str(), sessions)?;
    Ok(inspect(&key, sessions, &prefs, &ids, None)?.state)
}

pub fn repair_pm_registration(
    root: &Path,
    sessions: &Path,
    revision: &str,
    session_id: Option<&str>,
) -> io::Result<()> {
    let key = gwt_core::paths::project_scope_hash(root);
    let project = key.as_str();
    let file = record_path(project);
    let candidates = candidate_ids(project, sessions)?;
    let previous = pm_registry::load_pm_prefs(&file)?
        .registration
        .map(|r| r.session_id)
        .or(pm_registry::pending_pm_review(&file)?.and_then(|r| r.session_id));
    let ids: Vec<_> = previous
        .as_deref()
        .filter(|id| gwt_agent::validate_session_id_path_component(id).is_ok())
        .into_iter()
        .chain(session_id)
        .collect();
    let _leases = gwt_agent::acquire_session_path_leases(sessions, &ids)?;
    pm_registry::with_pm_prefs_snapshot(&file, |prefs| {
        let _guard = lock()?;
        let review = pm_registry::pending_pm_review(&file)?;
        let locked = prefs
            .registration
            .as_ref()
            .map(|r| r.session_id.as_str())
            .or_else(|| review.as_ref()?.session_id.as_deref());
        if locked != previous.as_deref() {
            return Err(invalid(
                "PM registration changed. Refresh Agents and try again.",
            ));
        }
        let repair = inspect(&key, sessions, prefs, &candidates, session_id)?;
        if repair.state.revision != revision
            || session_id.is_some() && repair.replacement.is_none()
            || session_id.is_none() && repair.state.reason.is_none()
        {
            return Err(invalid(
                "PM registration or candidate changed. Refresh Agents and try again.",
            ));
        }
        if let (Some(mut registry), Some(id)) = (repair.registry, repair.stale_link) {
            // Only release this project's stale link. If a following write
            // fails the registration still needs repair, so retry is safe.
            let before = ProjectAgents::of(&registry, project);
            if let Some(assignments) = registry.project_assignments.get_mut(project) {
                assignments.retain(|_, a| {
                    a.role != AgentAssignmentRole::Pm || a.session_id.as_deref() != Some(&id)
                });
            }
            // Keep immutable import provenance for the original member even
            // when two projects imported the same display name. The exact
            // identity check prevents that proof from granting this Session.
            if !before.same_state(&ProjectAgents::of(&registry, project)) {
                save_proving(&registry, Mirrors::Only(project))?;
            }
        }
        pm_registry::write_repaired_pm_registration(
            &file,
            prefs.registration.as_ref(),
            review.as_ref(),
            repair.replacement,
        )
    })
}
