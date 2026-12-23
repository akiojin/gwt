//! Areas and shared items of the members working in one worktree (Issue #8951).
//!
//! The same-worktree-cohabitation specification, FR-013 / FR-014: the PM's
//! assignment itself permits cohabitation, so an area lives in that record and
//! nowhere else. Launch, stop and release never read it: a missing or refused
//! area holds nobody back.

use crate::agent_names::{AgentAssignmentRole, AgentMemberAssignment, AgentRoster};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};

/// What one assignment leads. Each entry has one owner per worktree.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssignmentScope {
    /// Areas whose primary member is the assignee.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub areas: Vec<String>,
    /// Items several areas touch, kept by the assignee alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared: Vec<SharedItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedItem {
    pub kind: SharedItemKind,
    /// Path relative to the worktree root.
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SharedItemKind {
    File,
    Generated,
    DependencyLock,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssignmentScopeAction {
    Read,
    /// Replace the scope of the assignment that still holds this reservation.
    Set {
        reservation_id: String,
        scope: AssignmentScope,
    },
    /// Give up an assignment that waits for its restore (Issue #8949).
    Release {
        reservation_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AssignmentScopeSnapshot {
    pub roster_revision: u64,
    pub assignments: Vec<AssignmentScopeView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AssignmentScopeView {
    pub agent_member_id: String,
    pub name: String,
    pub issue_number: Option<u64>,
    pub session_id: Option<String>,
    pub reservation_id: String,
    pub areas: Vec<String>,
    pub shared: Vec<SharedItem>,
    /// Nothing runs: the member is kept until its conversation is restored or
    /// the PM releases it.
    pub waiting_for_restore: bool,
}

pub fn mutate_assignment_scope(
    root: &Path,
    sessions_dir: &Path,
    action: AssignmentScopeAction,
) -> Result<AssignmentScopeSnapshot, String> {
    if let AssignmentScopeAction::Release { reservation_id } = &action {
        crate::agent_names::release_waiting_seat(root, sessions_dir, reservation_id)?;
    }
    // Reading reaps assignments whose Session ended, so a member who left
    // never keeps an area or a shared item from its successor.
    let roster = crate::agent_names::read_project_roster(root, sessions_dir)?;
    let AssignmentScopeAction::Set {
        reservation_id,
        scope,
    } = action
    else {
        return Ok(snapshot(root, &roster));
    };
    let scope = scope.normalized()?;
    let worktrees = session_worktrees(&roster, sessions_dir);
    let path = crate::issue_monitor_prefs_path_for_repo_path(root);
    let (saved, ()) = crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
        let roster = prefs
            .agent_roster
            .as_mut()
            .ok_or_else(|| io::Error::other("Agent roster is missing"))?;
        write_scope(root, roster, &reservation_id, scope, &worktrees).map_err(io::Error::other)
    })
    .map_err(|error| error.to_string())?;
    Ok(snapshot(
        root,
        saved.agent_roster.as_ref().expect("saved roster"),
    ))
}

/// Refusing here only refuses the record; it starts and stops nobody.
fn write_scope(
    root: &Path,
    roster: &mut AgentRoster,
    reservation_id: &str,
    scope: AssignmentScope,
    worktrees: &BTreeMap<String, PathBuf>,
) -> Result<(), String> {
    let implements = |assignment: &AgentMemberAssignment| {
        assignment.role == AgentAssignmentRole::Implementation
            && crate::agent_names::assignment_belongs_to(root, assignment)
    };
    let (index, target) = roster
        .members
        .iter()
        .enumerate()
        .find_map(|(index, member)| {
            let assignment = member.assignment.as_ref()?;
            (assignment.reservation_id == reservation_id && implements(assignment))
                .then_some((index, assignment))
        })
        .ok_or_else(|| {
            format!(
                "No implementation assignment holds reservation {reservation_id} now; read issue.monitor.assignment.read and retry with the current reservation_id"
            )
        })?;
    for (other, member) in roster.members.iter().enumerate() {
        let Some(held) = member
            .assignment
            .as_ref()
            .filter(|held| {
                other != index && implements(held) && share_worktree(target, held, worktrees)
            })
            .and_then(|held| held.scope.as_ref())
        else {
            continue;
        };
        if let Some(taken) = scope.first_owned_by(held) {
            return Err(format!(
                "{taken} already belongs to {} ({}) in this worktree; release it from that assignment first",
                member.name, member.agent_member_id
            ));
        }
    }
    let scope = (scope != AssignmentScope::default()).then_some(scope);
    let assignment = roster.members[index]
        .assignment
        .as_mut()
        .expect("matched assignment");
    if assignment.scope != scope {
        assignment.scope = scope;
        roster.revision = roster
            .revision
            .checked_add(1)
            .ok_or("Agent roster revision exhausted")?;
    }
    Ok(())
}

fn session_worktrees(roster: &AgentRoster, sessions_dir: &Path) -> BTreeMap<String, PathBuf> {
    roster
        .members
        .iter()
        .filter_map(|member| member.assignment.as_ref()?.session_id.clone())
        .filter_map(|id| {
            let session =
                gwt_agent::Session::load(&sessions_dir.join(format!("{id}.toml"))).ok()?;
            Some((id, session.worktree_path))
        })
        .collect()
}

/// An assignment whose Session is not known yet will open its Issue's worktree.
fn share_worktree(
    a: &AgentMemberAssignment,
    b: &AgentMemberAssignment,
    worktrees: &BTreeMap<String, PathBuf>,
) -> bool {
    let worktree = |assignment: &AgentMemberAssignment| {
        assignment
            .session_id
            .as_ref()
            .and_then(|id| worktrees.get(id))
    };
    match (worktree(a), worktree(b)) {
        (Some(a), Some(b)) => a == b,
        _ => a.issue_number.is_some() && a.issue_number == b.issue_number,
    }
}

impl AssignmentScope {
    /// One spelling per area and path, so two owners cannot differ by spelling.
    fn normalized(self) -> Result<Self, String> {
        let mut seen = BTreeSet::new();
        let mut areas = Vec::new();
        for area in self.areas {
            let area = area.trim().to_string();
            if area.is_empty() {
                return Err("An area must not be blank".into());
            }
            if !seen.insert(area.clone()) {
                return Err(format!("Area {area} is listed twice"));
            }
            areas.push(area);
        }
        seen.clear();
        let mut shared = Vec::new();
        for SharedItem { kind, path } in self.shared {
            let normalized = relative_path(&path).ok_or_else(|| {
                format!("Shared item path {path:?} must be relative to the worktree root")
            })?;
            if !seen.insert(normalized.clone()) {
                return Err(format!("Shared item {normalized} is listed twice"));
            }
            shared.push(SharedItem {
                kind,
                path: normalized,
            });
        }
        Ok(Self { areas, shared })
    }

    fn first_owned_by(&self, held: &Self) -> Option<String> {
        self.areas
            .iter()
            .find(|area| held.areas.contains(area))
            .map(|area| format!("Area {area}"))
            .or_else(|| {
                self.shared
                    .iter()
                    .find(|item| held.shared.iter().any(|other| other.path == item.path))
                    .map(|item| format!("Shared item {}", item.path))
            })
    }
}

fn relative_path(path: &str) -> Option<String> {
    let path = path.trim().replace('\\', "/");
    if path.starts_with('/') || path.as_bytes().get(1) == Some(&b':') {
        return None;
    }
    let parts = path
        .split('/')
        .filter(|part| !matches!(*part, "" | "."))
        .collect::<Vec<_>>();
    (!parts.is_empty() && !parts.contains(&"..")).then(|| parts.join("/"))
}

fn snapshot(root: &Path, roster: &AgentRoster) -> AssignmentScopeSnapshot {
    let assignments = roster
        .members
        .iter()
        .filter_map(|member| {
            let assignment = member.assignment.as_ref().filter(|assignment| {
                assignment.role == AgentAssignmentRole::Implementation
                    && crate::agent_names::assignment_belongs_to(root, assignment)
            })?;
            let scope = assignment.scope.clone().unwrap_or_default();
            Some(AssignmentScopeView {
                agent_member_id: member.agent_member_id.clone(),
                name: member.name.clone(),
                issue_number: assignment.issue_number,
                session_id: assignment.session_id.clone(),
                reservation_id: assignment.reservation_id.clone(),
                areas: scope.areas,
                shared: scope.shared,
                waiting_for_restore: assignment.is_waiting_seat(),
            })
        })
        .collect();
    AssignmentScopeSnapshot {
        roster_revision: roster.revision,
        assignments,
    }
}
