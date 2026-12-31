//! #8553, ruling 53: one PM identity for new conversations on this machine.
//! Existing Sessions and assignments retain their actual members.

use super::*;
use crate::agent_names::TraitReasoningLevel;

fn legacy_reasoning(profile: &crate::pm_registry::PmLaunchProfile) -> Option<TraitReasoningLevel> {
    let effort = profile.reasoning.as_deref();
    let normalized = if profile.agent_id == "codex" {
        gwt_agent::codex_reasoning_effort(profile.model.as_deref(), effort)
    } else {
        effort
    };
    match normalized? {
        "low" => Some(TraitReasoningLevel::Low),
        "medium" | "standard" => Some(TraitReasoningLevel::Standard),
        "high" => Some(TraitReasoningLevel::High),
        "xhigh" | "max" | "ultracode" => Some(TraitReasoningLevel::Max),
        _ => None,
    }
}

/// Called by both the GUI and standalone daemon before accepting launches.
/// Leave a clean installation for first-run setup. A second writer checks
/// the roster again under the same locks used for PM profile edits.
pub fn prepare_agent_storage() -> io::Result<()> {
    migrate_to_final_storage()?;
    ensure_dedicated_pm(false)?;
    move_closed_histories_out().map(|_| ())
}

/// An already open project may bypass first-run setup. Its first launch
/// still needs the same machine identity before capturing the GUI draft.
pub fn ensure_pm_for_launch() -> io::Result<()> {
    ensure_dedicated_pm(true)
}

fn ensure_dedicated_pm(launching: bool) -> io::Result<()> {
    let observed = load_proving(Mirrors::None)?;
    let observed_has_pm = observed.as_ref().and_then(dedicated_member).is_some();
    let designation = if observed_has_pm {
        None
    } else {
        crate::first_run_setup::load_designation().unwrap_or_else(|error| {
            tracing::warn!(%error, "Ignoring unreadable legacy PM designation");
            None
        })
    };
    if !launching
        && observed
            .as_ref()
            .and_then(|r| r.roster.as_ref())
            .is_none_or(|r| r.members.is_empty())
        && designation.is_none()
        && !crate::pm_registry::has_pm_source()?
    {
        return Ok(());
    }
    if observed.is_none_or(|r| r.phase != RegistryPhase::Active) {
        ensure_active(None)?;
    }
    crate::pm_registry::with_adopted_pm_settings(|source, profile| {
        let _guard = lock()?;
        let mirrors = if observed_has_pm {
            Mirrors::None
        } else {
            source.map(Mirrors::Only).unwrap_or(Mirrors::None)
        };
        let mut registry = load_proving(mirrors)?
            .filter(|r| r.phase == RegistryPhase::Active)
            .ok_or_else(|| invalid("The Agent roster is unavailable."))?;
        if dedicated_member(&registry).is_some() {
            if unconfirmed_path().try_exists()? {
                confirm_durable()?;
            }
            return Ok(());
        }
        let prior = source
            .and_then(|key| {
                adopted_member(&registry, key).or_else(|| selected_pm_member(&registry, key))
            })
            .or_else(|| {
                let choice = designation.as_ref()?;
                registry
                    .roster
                    .as_ref()?
                    .members
                    .iter()
                    .find(|m| choice.names(&m.agent_member_id, &m.name))
                    .cloned()
            });
        let roster = registry.roster.get_or_insert_with(|| AgentRoster {
            schema_version: 3,
            revision: 0,
            members: Vec::new(),
        });
        let name = designation
            .as_ref()
            .filter(|choice| choice.member_id.is_none())
            .map(|choice| choice.name.as_str())
            .filter(|name| {
                !roster
                    .members
                    .iter()
                    .any(|m| m.name.trim().to_lowercase() == name.trim().to_lowercase())
            })
            // Nobody named it, so it is called by its role (work-slots FR-002).
            .or(Some(crate::pm_look::ROLES[0]).filter(|name| {
                !(roster.members.iter()).any(|m| m.name.trim().eq_ignore_ascii_case(name))
            }));
        add_dedicated_pm(roster, &profile.agent_id, name)?;
        let traits = &mut roster.members[0].traits;
        let mut inherited = prior.map(|pm| pm.traits).unwrap_or_default();
        inherited.dedicated_pm = true;
        inherited.preset_kind = None;
        inherited.proficiency = inherited.proficiency.or(traits.proficiency);
        inherited.reasoning_level = inherited
            .reasoning_level
            .or_else(|| legacy_reasoning(&profile))
            .or(traits.reasoning_level);
        *traits = inherited;
        commit_pm_identity_proving(&mut registry, mirrors)
    })
}

/// Selection may already point at a successor. Only a verified registration
/// in the adopted project identifies the PM that ran its last conversation.
fn adopted_member(registry: &Registry, project: &str) -> Option<AgentMember> {
    let key = ProjectKey::parse(project).ok()?;
    let registration = crate::pm_registry::load_pm_prefs(&record_path(project))
        .ok()?
        .registration?;
    let sessions = gwt_core::paths::gwt_sessions_dir();
    let id = &registration.session_id;
    gwt_agent::validate_session_id_path_component(id).ok()?;
    let session = gwt_agent::Session::load(&sessions.join(format!("{id}.toml"))).ok()?;
    if session.id != *id
        || registration.agent_id != session.agent_id.command()
        || normalized_pm_path(Path::new(&registration.worktree_path))
            != normalized_pm_path(&session.worktree_path)
    {
        return None;
    }
    conversation_member(registry, &key, &session).ok()
}

/// A native Restart reuses the source conversation, whereas an explicit
/// new conversation (including a restart fallback) uses the dedicated PM.
pub(super) fn restart_member(
    registry: &Registry,
    key: &ProjectKey,
    sessions: &Path,
    id: &str,
) -> io::Result<AgentMember> {
    gwt_agent::validate_session_id_path_component(id).map_err(invalid)?;
    let session = gwt_agent::Session::load(&sessions.join(format!("{id}.toml")))?;
    if session.id != id {
        return Err(invalid(
            "The original PM conversation has a different Session ID.",
        ));
    }
    conversation_member(registry, key, &session)
}

pub(super) fn conversation_member(
    registry: &Registry,
    key: &ProjectKey,
    session: &gwt_agent::Session,
) -> io::Result<AgentMember> {
    let proof = pm_session_identity(key, session)?;
    let owner = session.agent_member_id.as_deref().or_else(|| {
        let legacy = registry
            .pm_projects
            .get(key.as_str())?
            .legacy_sessions
            .get(&session.id)?;
        (legacy.session_identity_sha256 == proof).then_some(legacy.member_id.as_str())
    });
    owner
        .and_then(|member| project_member(registry, key.as_str(), member))
        .filter(|member| member.pm_eligible)
        .ok_or_else(|| invalid("The original PM conversation has no verified member."))
}

impl SessionMemberSnapshot {
    pub fn pm_launch_member(
        &self,
        key: &ProjectKey,
        restart: Option<(&Path, &str)>,
    ) -> io::Result<Option<AgentMember>> {
        match (&self.registry, restart) {
            (Some(registry), Some((sessions, id))) if self.dedicated_pm().is_some() => {
                restart_member(registry, key, sessions, id).map(Some)
            }
            _ => self.configured_pm_member(key),
        }
    }
}
