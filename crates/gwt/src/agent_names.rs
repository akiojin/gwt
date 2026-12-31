//! Persistent, localized Agent identities and exact project assignments.

use crate::agent_registry::SessionMember;
use crate::execution_environments::local_models::runs_on_a_server;
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashSet},
    fs::OpenOptions,
    io::{self, Read, Write},
    path::Path,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRoster {
    pub schema_version: u32,
    pub revision: u64,
    pub members: Vec<AgentMember>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMember {
    pub agent_member_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub pm_eligible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pm_project_key: Option<String>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_session_id: Option<String>,
    #[serde(default)]
    pub last_issue_number: Option<u64>,
    #[serde(default)]
    pub last_spec_number: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_owner_project_key: Option<String>,
    #[serde(default)]
    pub assignment: Option<AgentMemberAssignment>,
    /// Fixed traits of this agent (SPEC #7007 items 26, 43 and 48).
    #[serde(default, skip_serializing_if = "AgentTraits::is_unset")]
    pub traits: AgentTraits,
    /// The agent's avatar (SPEC #7007 items 17, 18 and 20). It belongs to the
    /// agent, so a tool change never touches it.
    #[serde(default, skip_serializing_if = "AgentAvatar::is_unset")]
    pub avatar: AgentAvatar,
    /// The only projects that use this agent (settings-and-profiles FR-035).
    /// Empty for an agent of this computer.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub only_projects: BTreeSet<String>,
    /// The project this roster was read for does not use this agent. It is
    /// worked out for each project and never saved with the agent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub left_out: bool,
    /// gwt made it to have as many places as may run at once; nobody
    /// registered it (work-slots FR-027).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub place: bool,
}

/// Preset avatars an agent can choose (SPEC #7007 item 96). The GUI draws
/// each id; an id outside this list is refused when saved.
pub const AVATAR_PRESET_IDS: &[&str] = &["cat", "owl", "bear", "fox", "penguin", "robot"];

/// Where an agent's avatar comes from. `Upload` is an image the user
/// provides (T-018).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentAvatarKind {
    #[default]
    Default,
    Preset,
    Upload,
}

/// An agent's avatar. The default draws the agent's initial.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentAvatar {
    #[serde(default)]
    pub kind: AgentAvatarKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_id: Option<String>,
    /// The uploaded image (T-018) as a `data:image/png;base64,` URL. The GUI
    /// crops and scales the picked file to a small square PNG, and it is kept
    /// only in this machine's ledger.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// The color behind the initial, 1 to [`AVATAR_COLOR_COUNT`]. Without one
    /// the initial is drawn plain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u8>,
}

/// Colors the GUI can draw behind an initial.
pub const AVATAR_COLOR_COUNT: u8 = 6;

/// Largest uploaded avatar PNG the ledger keeps, in decoded bytes.
pub const AVATAR_IMAGE_MAX_BYTES: usize = 64 * 1024;
const AVATAR_IMAGE_PREFIX: &str = "data:image/png;base64,";

impl AgentAvatar {
    pub fn is_unset(&self) -> bool {
        *self == Self::default()
    }

    /// Refuse an avatar the GUI cannot draw.
    pub(crate) fn validated(self) -> Result<Self, String> {
        match self.kind {
            AgentAvatarKind::Default => match self.color {
                Some(color) if !(1..=AVATAR_COLOR_COUNT).contains(&color) => {
                    Err("Choose one of the colors".into())
                }
                color => Ok(Self {
                    color,
                    ..Self::default()
                }),
            },
            AgentAvatarKind::Preset => match self.preset_id.as_deref() {
                Some(id) if AVATAR_PRESET_IDS.contains(&id) => Ok(Self {
                    image: None,
                    color: None,
                    ..self
                }),
                _ => Err("Choose one of the preset avatars".into()),
            },
            AgentAvatarKind::Upload => {
                use base64::Engine as _;
                let refused = || {
                    format!(
                        "The avatar image must be a PNG of at most {} KiB",
                        AVATAR_IMAGE_MAX_BYTES / 1024
                    )
                };
                let encoded = self
                    .image
                    .as_deref()
                    .and_then(|image| image.strip_prefix(AVATAR_IMAGE_PREFIX))
                    .ok_or_else(refused)?;
                // Bound the work before decoding: 4 base64 chars carry 3 bytes.
                if encoded.len() > AVATAR_IMAGE_MAX_BYTES.div_ceil(3) * 4 {
                    return Err(refused());
                }
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .map_err(|_| refused())?;
                if bytes.len() > AVATAR_IMAGE_MAX_BYTES || !bytes.starts_with(b"\x89PNG\r\n\x1a\n")
                {
                    return Err(refused());
                }
                Ok(Self {
                    kind: AgentAvatarKind::Upload,
                    preset_id: None,
                    image: self.image,
                    color: None,
                })
            }
        }
    }
}

/// Longest personality text an agent may carry. Item 180 fixes that a cap
/// exists and leaves its value open; this is the working value.
pub const PERSONALITY_MAX_CHARS: usize = 4000;

/// Tool-independent reasoning level of an agent (item 48).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraitReasoningLevel {
    Low,
    Standard,
    High,
    Max,
}

/// Tool-independent speed of an agent (item 48).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraitSpeed {
    Normal,
    Fast,
    Fastest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetKind {
    Implementation,
    BugFix,
    Design,
    Verification,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Proficiency {
    #[serde(rename = "level_1")]
    Level1,
    #[serde(rename = "level_2")]
    Level2,
    #[serde(rename = "level_3")]
    Level3,
}

/// What an agent is, whichever tool it runs on. An unset level or speed
/// leaves the launched tool's own setting in place.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTraits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_kind: Option<PresetKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proficiency: Option<Proficiency>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dedicated_pm: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_level: Option<TraitReasoningLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<TraitSpeed>,
    /// Instructions the agent reads when a session starts (item 43).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub personality: Option<String>,
}

impl AgentTraits {
    pub fn is_unset(&self) -> bool {
        *self == Self::default()
    }

    /// Trim the personality and refuse one over the cap. The text is
    /// otherwise passed through as written (item 180).
    pub(crate) fn normalized(mut self) -> Result<Self, String> {
        self.personality = self
            .personality
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty());
        if self
            .personality
            .as_ref()
            .is_some_and(|text| text.chars().count() > PERSONALITY_MAX_CHARS)
        {
            return Err(format!(
                "Personality is limited to {PERSONALITY_MAX_CHARS} characters"
            ));
        }
        Ok(self)
    }
}

/// Start a candidate with the speed of this computer (work-slots FR-016), or,
/// where none was chosen, with the one saved for its registered agent. The
/// reasoning belongs to the Issue (Issue #9052).
///
/// Call it before the execution environment's runtime options and before any
/// value chosen for one launch, which wins (item 189).
pub(crate) fn apply_speed(
    prefs: &crate::SchedulerPrefs,
    store: Option<&crate::execution_environments::Store>,
    profile: &mut crate::SchedulerLaunchProfile,
) {
    let speed = store.and_then(|store| store.speed).or_else(|| {
        let member_id = profile.agent_member_id.as_deref()?;
        member_traits(prefs, member_id)?.speed
    });
    if let Some(speed) = speed {
        crate::launch_wizard::apply_agent_speed(profile, speed);
    }
}

/// What to say when work that is set to be fast starts at the standard
/// speed (Issue #9052, launch-resolver FR-023).
pub fn standard_speed_reason(
    project_root: &Path,
    member_id: &str,
    config: &gwt_agent::LaunchConfig,
) -> Option<String> {
    if config.fast_mode || config.codex_speed != gwt_agent::CodexSpeed::Off {
        return None;
    }
    let store = crate::execution_environments::load().unwrap_or_default();
    let speed = store.speed.or_else(|| {
        let path = crate::scheduler_prefs_path_for_repo_path(project_root);
        let prefs = crate::load_scheduler_prefs(&path).ok()?;
        member_traits(&prefs, member_id)?.speed
    })?;
    if speed == TraitSpeed::Normal {
        return None;
    }
    let reason = crate::execution_environments::paid_speed(
        config.agent_id.command(),
        config.model.as_deref(),
        store.paid_speed_allowed,
    )
    .map_or_else(
        || format!("{} has no faster speed", config.agent_id.display_name()),
        str::to_string,
    );
    Some(format!("Working at the standard speed: {reason}."))
}

/// The traits a registered agent works with in this project.
pub(crate) fn member_traits(prefs: &crate::SchedulerPrefs, member_id: &str) -> Option<AgentTraits> {
    prefs
        .agent_roster
        .as_ref()?
        .members
        .iter()
        .find(|member| member.agent_member_id == member_id)
        .map(|member| prefs.project_crew.traits(member))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMemberAssignment {
    #[serde(default)]
    pub role: AgentAssignmentRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pm_profile_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_key: Option<String>,
    pub reservation_id: String,
    pub session_id: Option<String>,
    pub issue_number: Option<u64>,
    pub spec_number: Option<u64>,
    pub delivery_id: Option<String>,
    #[serde(default)]
    pub host_id: String,
    pub host_pid: u32,
    pub host_started_at: Option<u64>,
    /// Issue #8951: what this member leads among those sharing its worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<crate::assignment_scope::AssignmentScope>,
    /// Issue #8949: set from the end of a Session until its conversation is
    /// restored. It stays `Opening` while the restored Session runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<SeatRestore>,
    /// Sessions the current one succeeded, oldest first: by a restore, or by
    /// taking over the Issue whose seats waited for one (Issue #8986).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub succeeded_sessions: Vec<String>,
}

/// The conversation a reservation keeps its member for (Issue #8949). The
/// session-assignment-authority specification, FR-008 / FR-009: the
/// reservation survives a restart, and only its restore or the PM ends the wait.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatRestore {
    pub session_id: String,
    pub state: SeatRestoreState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeatRestoreState {
    /// The Session ended with its host, and its window is kept for restore.
    Waiting,
    /// A restore was refused or failed. The Session is no longer retried by
    /// itself, but nobody gave up the assignment.
    Refused,
    /// The reserving host is opening, or has opened, the restored Session.
    Opening,
}

/// Accounting facts only; PM authority still comes from the registered Session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentAssignmentRole {
    #[default]
    Implementation,
    Review,
    Pm,
}

impl AgentMemberAssignment {
    /// The PM may write the scope at any time (#8951) and any reader may note
    /// the wait for a restore (#8949), so a copy captured earlier still names
    /// this reservation when only those differ.
    pub(crate) fn is_same_reservation(&self, other: &Self) -> bool {
        let mut other = other.clone();
        other.scope.clone_from(&self.scope);
        other.restore.clone_from(&self.restore);
        *self == other
    }

    /// The member is kept for a conversation that is not open now.
    pub(crate) fn is_waiting_seat(&self) -> bool {
        self.restore
            .as_ref()
            .is_some_and(|seat| seat.state != SeatRestoreState::Opening)
    }

    /// The Session whose conversation this reservation holds.
    fn seat_session(&self) -> Option<&str> {
        self.session_id
            .as_deref()
            .or_else(|| Some(self.restore.as_ref()?.session_id.as_str()))
    }

    fn reserving_host_is_alive(&self) -> bool {
        crate::process::is_host_process_alive(self.host_pid)
            && self.host_started_at.is_none_or(|started| {
                crate::process::host_process_start_time(self.host_pid)
                    .is_none_or(|current| current == started)
            })
    }

    /// Whether this machine made the reservation. macOS renames a machine whose
    /// name is taken on the network, so another name alone does not make it
    /// another machine: the runtime record that the same process left here, with
    /// its pid and start time, shows it is this one.
    fn is_from_this_machine(&self, sessions_dir: &Path) -> bool {
        self.host_id.is_empty()
            || self.host_id == crate::process::current_hostname()
            || self
                .seat_session()
                .filter(|id| gwt_agent::validate_session_id_path_component(id).is_ok())
                .zip(self.host_started_at.filter(|started| *started > 0))
                .is_some_and(|(id, started)| {
                    let path =
                        gwt_agent::runtime_state_path_for_pid(sessions_dir, self.host_pid, id);
                    gwt_agent::SessionRuntimeState::load(&path)
                        .is_ok_and(|runtime| runtime.host_started_at == Some(started))
                })
    }

    /// Whether the end of its Session left this seat to be restored: the host
    /// that ran it is gone, or an earlier step already noted the wait.
    fn is_left_for_restore(&self) -> bool {
        self.role == AgentAssignmentRole::Implementation
            && self.is_from_this_machine(&gwt_core::paths::gwt_sessions_dir())
            && (self.is_waiting_seat() || !self.reserving_host_is_alive())
    }

    /// Return a seat whose restore did not succeed to its conversation.
    fn return_to_wait(&mut self) {
        if let Some(seat) = self.restore.as_mut() {
            seat.state = SeatRestoreState::Refused;
            self.succeeded_sessions.retain(|id| *id != seat.session_id);
            self.session_id = Some(seat.session_id.clone());
        }
    }
}

impl AgentMember {
    pub(crate) fn holds_pm_role(&self) -> bool {
        self.traits.dedicated_pm
            || self.pm_project_key.is_some()
            || self
                .assignment
                .as_ref()
                .is_some_and(|assignment| assignment.role == AgentAssignmentRole::Pm)
    }

    /// A place gwt made that never held any work.
    pub(crate) fn is_blank_place(&self) -> bool {
        self.place
            && !self.holds_pm_role()
            && self.assignment.is_none()
            && self.origin_session_id.is_none()
            && self.last_issue_number.is_none()
            && self.last_spec_number.is_none()
            && self.last_owner_project_key.is_none()
            && self.only_projects.is_empty()
    }

    /// An agent its project leaves out takes nothing new; work it already has
    /// is finished.
    pub fn implementation_eligible(&self) -> bool {
        !self.holds_pm_role()
            && match &self.assignment {
                Some(assignment) => assignment.role == AgentAssignmentRole::Implementation,
                None => !self.left_out,
            }
    }

    pub fn belongs_to_another_project(&self, key: &str) -> bool {
        !self.only_projects.is_empty() && !self.only_projects.contains(key)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentRosterAction {
    Read,
    Add {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default)]
        pm_eligible: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning: Option<String>,
    },
    Rename {
        member_id: String,
        name: String,
    },
    Resize {
        size: usize,
    },
    SetPmEligibility {
        member_id: String,
        eligible: bool,
    },
    SelectPm {
        member_id: String,
    },
    /// The ledger order is the assignee priority: an idle member nearer the
    /// top is reserved first.
    Move {
        member_id: String,
        direction: RosterMoveDirection,
    },
    Remove {
        member_id: String,
    },
    /// Replace the member's fixed traits. A launch never writes them.
    SetTraits {
        member_id: String,
        traits: AgentTraits,
    },
    /// Replace the member's avatar. A tool change never writes it.
    SetAvatar {
        member_id: String,
        avatar: AgentAvatar,
    },
    SetTuning(MemberTuning),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RosterMoveDirection {
    Up,
    Down,
}

/// Sparse future-launch changes share the target core revision. Omitted fields are retained.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemberTuning {
    pub member_id: String,
    #[serde(deserialize_with = "required_nullable_text")]
    pub model: Option<String>,
    #[serde(deserialize_with = "required_nullable_text")]
    pub reasoning: Option<String>,
    pub expected_core_revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "present_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub runtime_target: Option<Option<gwt_agent::LaunchRuntimeTarget>>,
}

/// Tells a field that is `null` (`Some(None)`) from one that is absent.
pub(crate) fn present_nullable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

fn required_nullable_text<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Option::<String>::deserialize(deserializer)
}

impl AgentRoster {
    pub fn enabled_count(&self) -> usize {
        self.members.len()
    }

    pub fn implementation_enabled_count(&self) -> usize {
        self.workers().count()
    }

    /// Everybody this project may give work to, its Project Manager aside.
    pub(crate) fn workers(&self) -> impl Iterator<Item = &AgentMember> {
        // A review is already counted in occupied slots. Keep its member in
        // the workforce cap while excluding it from implementation selection.
        self.members.iter().filter(|member| {
            !member.holds_pm_role() && (!member.left_out || member.assignment.is_some())
        })
    }

    /// Agents a project could use, with the ones it leaves out itself.
    pub(crate) fn workforce(&self) -> usize {
        self.members
            .iter()
            .filter(|member| {
                !member.holds_pm_role() && (!member.left_out || member.only_projects.is_empty())
            })
            .count()
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        if !matches!(self.schema_version, 1..=3) {
            return Err("Unsupported Agent roster schema".into());
        }
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        let mut pm_projects = HashSet::new();
        if self.members.is_empty() {
            return Err("At least one Agent member must remain registered".into());
        }
        for member in &self.members {
            if let Some(key) = &member.pm_project_key {
                gwt_core::repo_hash::ProjectKey::parse(key).map_err(|error| error.to_string())?;
                if !member.pm_eligible || !pm_projects.insert(key) {
                    return Err("Configured PM must be eligible and unique for its project".into());
                }
            }
            if member.agent_member_id.is_empty()
                || member.name.trim().is_empty()
                || !ids.insert(&member.agent_member_id)
                || (self.schema_version == 1 && !names.insert(member.name.trim().to_lowercase()))
            {
                return Err("Agent roster contains an ambiguous identity".into());
            }
        }
        Ok(())
    }

    pub(crate) fn add(
        &mut self,
        history: &Path,
        agent_id: Option<String>,
        name: Option<&str>,
    ) -> Result<(), String> {
        let known = self
            .members
            .iter()
            .map(|member| member.name.clone())
            .collect();
        let language = gwt_config::Settings::load()
            .map(|settings| settings.ai.effective_language())
            .unwrap_or("en");
        let name = if let Some(name) = name {
            let name = name.trim();
            if name.is_empty() {
                return Err("Enter a display name".into());
            }
            if self
                .members
                .iter()
                .any(|member| member.name.trim().to_lowercase() == name.to_lowercase())
            {
                return Err("This name is already registered".into());
            }
            remember(history, &HashSet::from([name.to_string()]))?;
            name.to_string()
        } else {
            allocate(history, language, &HashSet::new(), &known)?
        };
        self.members.push(AgentMember {
            agent_member_id: uuid::Uuid::new_v4().to_string(),
            agent_id,
            name,
            pm_eligible: false,
            pm_project_key: None,
            created_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
            origin_session_id: None,
            last_issue_number: None,
            last_spec_number: None,
            last_owner_project_key: None,
            assignment: None,
            traits: Default::default(),
            avatar: Default::default(),
            only_projects: Default::default(),
            left_out: false,
            place: false,
        });
        Ok(())
    }

    /// Ensure that the roster can supply the requested number of implementation members.
    pub(crate) fn resize(
        &mut self,
        size: usize,
        history: &Path,
        agent_id: &str,
    ) -> Result<(), String> {
        while self.workforce() < size {
            self.add(history, Some(canonical_tool(agent_id)?), None)?;
        }
        self.validate()
    }
}

pub(crate) fn history_for_prefs(path: &Path) -> Result<std::path::PathBuf, String> {
    if crate::scheduler::machine_managed_monitor_prefs(path)
        && crate::agent_registry::is_active().map_err(|error| error.to_string())?
    {
        return Ok(crate::agent_registry::history_path());
    }
    path.parent()
        .and_then(Path::parent)
        .map(|project| project.join("agent-names.jsonl"))
        .ok_or_else(|| "Agent roster preferences have no project parent".into())
}

fn canonical_tool(value: &str) -> Result<String, String> {
    let tool = gwt_agent::resolve_agent_id(value).ok_or("Unknown Agent tool")?;
    Ok(tool.command().to_string())
}

pub(crate) fn validate_registration_tool(value: &str) -> Result<(), String> {
    match gwt_agent::resolve_agent_id(value) {
        Some(gwt_agent::AgentId::Custom(id))
            if crate::scheduler::custom_coding_agent_definition(&id).is_none() =>
        {
            Err("Choose a known coding tool when registering an Agent".into())
        }
        Some(_) => Ok(()),
        None => Err("Unknown Agent tool".into()),
    }
}

/// Upgrade provider-only preferences under the existing project writer lock.
/// Current assignments keep their person and tool throughout migration.
fn synchronize_roster_tools(
    root: &Path,
    prefs: &mut crate::SchedulerPrefs,
    path: &Path,
    sessions_dir: &Path,
    requested_tool: Option<&str>,
) -> Result<(), String> {
    if let Some(roster) = prefs.agent_roster.as_ref() {
        roster.validate()?;
    }
    if prefs
        .agent_roster
        .as_ref()
        .is_some_and(|roster| matches!(roster.schema_version, 2 | 3))
    {
        let project = gwt_core::paths::project_scope_hash(root);
        for member in &prefs.agent_roster.as_ref().expect("shared roster").members {
            let Some(assignment) = member.assignment.as_ref().filter(|assignment| {
                assignment.role == AgentAssignmentRole::Implementation
                    && assignment_belongs_to(root, assignment)
            }) else {
                continue;
            };
            let Some(id) = assignment.session_id.as_deref() else {
                continue;
            };
            let Some(session) = gwt_agent::Session::load(&sessions_dir.join(format!("{id}.toml")))
                .ok()
                .filter(|session| {
                    session.id == id
                        && gwt_core::paths::project_scope_hash(
                            session
                                .project_state_root
                                .as_deref()
                                .unwrap_or(&session.worktree_path),
                        ) == project
                })
            else {
                continue;
            };
            if let Some(fixed) = member.agent_id.as_deref() {
                let fixed = canonical_tool(fixed)?;
                let observed = session.agent_id.command();
                if fixed != observed
                    && registered_session_member_id(&session)?.as_deref()
                        != Some(member.agent_member_id.as_str())
                {
                    return Err(format!(
                        "Agent {} in project {project} has configured tool {fixed}, but Session {id} recording {observed} has no matching member identity",
                        member.name
                    ));
                }
            }
        }
        return validate_registered_profiles(prefs, &prefs.launch_profile_pool())
            .map_err(String::from);
    }
    let pool = prefs.launch_profile_pool();
    let tools: Vec<_> = pool
        .iter()
        .map(|profile| canonical_tool(&profile.agent_id))
        .collect::<Result<_, _>>()?;
    // Issue #7647: an agent may be running any of the project's environments.
    let listed = crate::execution_environments::load_for_work()
        .ok()
        .and_then(|store| prefs.followed_environments(&store))
        .unwrap_or_else(|| {
            crate::scheduler::normalize_project_execution_environments(
                prefs.execution_environments.clone(),
            )
        });
    let Some(roster) = prefs.agent_roster.as_mut() else {
        return Ok(());
    };
    let before = roster.clone();
    let fallback = tools
        .first()
        .cloned()
        .or_else(|| requested_tool.map(str::to_string))
        .unwrap_or_else(|| "codex".into());
    for (index, member) in roster.members.iter_mut().enumerate() {
        let observed = member
            .assignment
            .as_ref()
            .and_then(|assignment| assignment.session_id.as_ref())
            .and_then(|id| {
                gwt_agent::Session::load(&sessions_dir.join(format!("{id}.toml")))
                    .ok()
                    .filter(|session| {
                        session.id == *id
                            && gwt_core::paths::project_scope_hash(
                                session
                                    .project_state_root
                                    .as_deref()
                                    .unwrap_or(&session.worktree_path),
                            ) == gwt_core::paths::project_scope_hash(root)
                    })
            })
            .map(|session| session.agent_id.command().to_string());
        if let Some(fixed) = member.agent_id.as_deref() {
            let fixed = canonical_tool(fixed)?;
            if observed.as_ref().is_some_and(|observed| {
                observed != &fixed
                    && !listed.iter().any(|entry| {
                        // Claude Code or Codex runs on another company's key
                        // and on a local model.
                        &entry.tool == observed || runs_on_a_server(&entry.tool)
                    })
            }) {
                return Err(format!(
                    "Agent {} has a different live tool; waiting for its exact assignment",
                    member.name
                ));
            }
            member.agent_id = Some(fixed);
        } else {
            member.agent_id = Some(observed.unwrap_or_else(|| {
                tools
                    .get(index % tools.len().max(1))
                    .cloned()
                    .unwrap_or_else(|| fallback.clone())
            }));
        }
    }
    let mut migrated = Vec::new();
    let legacy = pool.iter().any(|profile| profile.agent_member_id.is_none());
    for (index, profile) in pool.iter().enumerate() {
        if profile.agent_member_id.is_some() {
            migrated.push(profile.clone());
            continue;
        }
        let tool = &tools[index];
        let mut matching: Vec<_> = roster
            .members
            .iter()
            .filter(|member| member.agent_id.as_ref() == Some(tool))
            .map(|member| member.agent_member_id.clone())
            .collect();
        if matching.is_empty() {
            roster.add(&history_for_prefs(path)?, Some(tool.clone()), None)?;
            matching.push(
                roster
                    .members
                    .last()
                    .expect("added member")
                    .agent_member_id
                    .clone(),
            );
        }
        for id in matching {
            let mut bound = profile.clone();
            bound.agent_member_id = Some(id);
            bound.agent_id = tool.clone();
            migrated.push(bound);
        }
    }
    if *roster != before {
        roster.revision = roster
            .revision
            .checked_add(1)
            .ok_or("Agent roster revision exhausted")?;
    }
    prefs.max_active_agents = roster.enabled_count();
    if legacy {
        prefs.set_launch_profile_pool(migrated);
    }
    validate_registered_profiles(prefs, &prefs.launch_profile_pool()).map_err(String::from)
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct RegisteredProfileError(String);

impl From<RegisteredProfileError> for String {
    fn from(error: RegisteredProfileError) -> Self {
        error.0
    }
}

/// Provider is only a capability key; a bound candidate must name its owner.
pub fn validate_registered_profiles(
    prefs: &crate::SchedulerPrefs,
    profiles: &[crate::SchedulerLaunchProfile],
) -> Result<(), RegisteredProfileError> {
    for profile in profiles {
        let Some(id) = profile.agent_member_id.as_ref() else {
            continue;
        };
        let member = prefs
            .agent_roster
            .as_ref()
            .and_then(|roster| {
                roster
                    .members
                    .iter()
                    .find(|member| &member.agent_member_id == id)
            })
            .ok_or_else(|| {
                RegisteredProfileError(format!(
                    "Registered Agent {id} is unavailable. Reload Agents."
                ))
            })?;
        let name = &member.name;
        // A temporary review occupies the member without invalidating the saved profile.
        if member.holds_pm_role() {
            return Err(RegisteredProfileError(format!(
                "Agent {name} is configured or reserved as PM. Choose another implementation candidate."
            )));
        }
        let tool = canonical_tool(&profile.agent_id).map_err(RegisteredProfileError)?;
        let Some(registered_tool) = member.agent_id.as_deref() else {
            return Err(RegisteredProfileError(format!(
                "Agent {name} needs a registered tool. Reload Agents."
            )));
        };
        if registered_tool != tool {
            return Err(RegisteredProfileError(format!(
                "Agent {name} uses {registered_tool}, but this project's saved launch settings start it with {tool}. Ask the Project Manager to save the launch settings for {name} with {registered_tool}."
            )));
        }
    }
    Ok(())
}

/// Normalize numerical configuration writes under the existing prefs lock.
pub(crate) fn synchronize_roster_capacity(
    prefs: &mut crate::SchedulerPrefs,
    prefs_path: &Path,
) -> io::Result<()> {
    let default_tool = prefs
        .launch_profile_pool()
        .first()
        .map(|profile| profile.agent_id.clone())
        .unwrap_or_else(|| "codex".into());
    if let Some(roster) = prefs.agent_roster.as_mut() {
        roster.validate().map_err(io::Error::other)?;
        if roster.schema_version == 1 && roster.enabled_count() < prefs.max_active_agents {
            let history = history_for_prefs(prefs_path).map_err(io::Error::other)?;
            roster
                .resize(prefs.max_active_agents, &history, &default_tool)
                .map_err(io::Error::other)?;
            roster.revision = roster
                .revision
                .checked_add(1)
                .ok_or_else(|| io::Error::other("Agent roster revision exhausted"))?;
        }
        prefs.max_active_agents = roster.enabled_count();
    }
    validate_registered_profiles(prefs, &prefs.launch_profile_pool()).map_err(io::Error::other)
}

pub(crate) const MAX_AGENT_ROSTER_SIZE: usize = 256;

pub(crate) fn validate_requested_roster_size(size: usize) -> Result<(), String> {
    if size > MAX_AGENT_ROSTER_SIZE {
        Err(format!(
            "Agent roster size must not exceed {MAX_AGENT_ROSTER_SIZE}"
        ))
    } else {
        Ok(())
    }
}

/// Only explicit capacity controls may resize the shared roster. Cached state
/// and complete preference saves have no authority to change membership.
pub(crate) fn resize_shared_roster(
    prefs: &mut crate::SchedulerPrefs,
    size: usize,
) -> Result<(), String> {
    validate_requested_roster_size(size)?;
    let tool = prefs
        .launch_profile_pool()
        .first()
        .map(|profile| profile.agent_id.clone())
        .unwrap_or_else(|| "codex".into());
    let Some(roster) = prefs
        .agent_roster
        .as_mut()
        .filter(|roster| matches!(roster.schema_version, 2 | 3))
    else {
        return Ok(());
    };
    let before = roster.clone();
    roster.resize(size, &crate::agent_registry::history_path(), &tool)?;
    if *roster != before {
        roster.revision = roster
            .revision
            .checked_add(1)
            .ok_or("Agent roster revision exhausted")?;
    }
    prefs.max_active_agents = roster.enabled_count();
    Ok(())
}

/// Have as many places as may work at once, in every project (work-slots
/// FR-004 and FR-027), and take back the ones that are too many and never held
/// work. A conversation that waits to be restored keeps its place without
/// working (FR-011), so there is one more for each of them. Nothing is written
/// while the number is right. `false` means that there is no project yet whose
/// list can hold the places, so it has to be asked again.
pub fn ensure_places(count: usize) -> io::Result<bool> {
    let snapshot = crate::agent_registry::SessionMemberSnapshot::load()?;
    let count = count
        .saturating_add(snapshot.most_waiting_seats())
        .min(MAX_AGENT_ROSTER_SIZE);
    let registered = snapshot
        .members()
        .iter()
        .filter(|member| !member.holds_pm_role() && member.only_projects.is_empty())
        .count();
    // Without a registry every project still has its own list, and nobody to
    // share the places with.
    if registered == 0 || registered == count {
        return Ok(registered == count);
    }
    if registered > count {
        return crate::agent_registry::remove_unused_places(count).map(|_| true);
    }
    for entry in std::fs::read_dir(gwt_core::paths::gwt_projects_dir())? {
        let path = entry?.path().join("project-state/issue-monitor.json");
        if path.try_exists()? {
            // The list is one for all projects, so any of them can extend it.
            return crate::scheduler::try_mutate_scheduler_prefs(&path, |prefs| {
                let members = |prefs: &crate::SchedulerPrefs| {
                    prefs
                        .agent_roster
                        .as_ref()
                        .map_or(0, |roster| roster.members.len())
                };
                let before = members(prefs);
                resize_shared_roster(prefs, count).map_err(io::Error::other)?;
                // The first agent of a project is one a person can see and
                // rename; only what is added here is a mere place.
                for member in prefs
                    .agent_roster
                    .iter_mut()
                    .flat_map(|roster| roster.members.iter_mut().skip(before))
                {
                    member.place = true;
                }
                Ok(())
            })
            .map(|_| true);
        }
    }
    Ok(false)
}

pub(crate) fn assignment_belongs_to(root: &Path, assignment: &AgentMemberAssignment) -> bool {
    assignment
        .project_key
        .as_deref()
        .is_none_or(|key| key == gwt_core::paths::project_scope_hash(root).as_str())
}

/// Every place that could take the work has some already.
pub(crate) const NO_IDLE_MEMBER: &str = "No idle Agent member is available";

/// Resolve a retained Session through its exact source, without changing its
/// bytes. `None` is a session without a registered member, whether or not it
/// recorded an id: that is no reason to refuse it (work-slots FR-021).
pub fn registered_session_member_id(
    session: &gwt_agent::Session,
) -> Result<Option<String>, String> {
    crate::agent_registry::SessionMemberSnapshot::load()
        .and_then(|snapshot| snapshot.session_member(session))
        .map(|member| match member {
            SessionMember::Registered(id) => Some(id),
            SessionMember::Unregistered | SessionMember::Unrecorded => None,
        })
        .map_err(|error| error.to_string())
}

fn ensure_roster(
    root: &Path,
    prefs: &mut crate::SchedulerPrefs,
    prefs_path: &Path,
    seed: &[AgentMember],
    sessions_dir: &Path,
    requested_tool: Option<&str>,
) -> Result<(), String> {
    if prefs.agent_roster.is_none() {
        // Legacy name history is a uniqueness ledger, never a list of members.
        let mut roster = AgentRoster {
            schema_version: 1,
            revision: 1,
            members: seed
                .iter()
                .cloned()
                .map(|member| AgentMember {
                    pm_eligible: false,
                    pm_project_key: None,
                    ..member
                })
                .collect(),
        };
        let default_tool = prefs
            .launch_profile_pool()
            .first()
            .map(|profile| profile.agent_id.clone())
            .or_else(|| requested_tool.map(str::to_string))
            .unwrap_or_else(|| "codex".into());
        roster.resize(
            prefs.max_active_agents.max(1),
            &history_for_prefs(prefs_path)?,
            &default_tool,
        )?;
        remember(
            &history_for_prefs(prefs_path)?,
            &roster
                .members
                .iter()
                .map(|member| member.name.clone())
                .collect(),
        )?;
        prefs.max_active_agents = roster.enabled_count();
        prefs.agent_roster = Some(roster);
    }
    synchronize_roster_tools(root, prefs, prefs_path, sessions_dir, requested_tool)?;
    prefs
        .agent_roster
        .as_ref()
        .expect("initialized roster")
        .validate()
}

fn initial_project_members(
    root: &Path,
    path: &Path,
    sessions_dir: &Path,
) -> Result<Vec<AgentMember>, String> {
    if crate::load_scheduler_prefs(path)
        .map_err(|error| error.to_string())?
        .agent_roster
        .is_some()
    {
        return Ok(Vec::new());
    }
    Ok(observed_project_member_seeds(sessions_dir)?
        .remove(gwt_core::paths::project_scope_hash(root).as_str())
        .unwrap_or_default())
}

/// Exact currently observed implementation Sessions, before any global projection.
/// The caller acquires their Session leases before source preferences/registry locks.
pub(crate) fn observed_project_member_seeds(
    sessions_dir: &Path,
) -> Result<std::collections::BTreeMap<String, Vec<AgentMember>>, String> {
    let sessions = sessions_dir;
    let inventory = crate::session_inventory::observe_machine_sessions(sessions);
    let mut members: std::collections::BTreeMap<String, Vec<AgentMember>> = Default::default();
    let mut names: std::collections::BTreeMap<String, HashSet<String>> = Default::default();
    for observed in inventory.sessions {
        if observed.role != crate::session_inventory::MachineSessionRole::Implementation {
            continue;
        }
        let session = gwt_agent::Session::load(
            &sessions.join(format!("{}.toml", observed.session.session_id)),
        )
        .map_err(|error| error.to_string())?;
        let Some(name) = session
            .agent_name
            .as_ref()
            .filter(|name| !name.trim().is_empty())
        else {
            continue;
        };
        let source = if let Some(key) = session.repo_hash.as_deref() {
            let recorded =
                gwt_core::repo_hash::ProjectKey::parse(key).map_err(|error| error.to_string())?;
            if observed.project_root.exists()
                && recorded != gwt_core::paths::project_scope_hash(&observed.project_root)
            {
                return Err(format!(
                    "Live Agent Session project identity changed: {}; restore its original project identity before roster migration",
                    session.id
                ));
            }
            recorded
        } else {
            gwt_core::paths::project_scope_hash(&observed.project_root)
        }
        .to_string();
        if !names
            .entry(source.clone())
            .or_default()
            .insert(name.to_lowercase())
        {
            return Err("Current Agent names are ambiguous; roster migration refused".into());
        }
        members
            .entry(source.clone())
            .or_default()
            .push(AgentMember {
                pm_eligible: false,
                pm_project_key: None,
                agent_member_id: session
                    .agent_member_id
                    .clone()
                    .unwrap_or_else(|| session.id.clone()),
                agent_id: Some(session.agent_id.command().to_string()),
                name: name.clone(),
                created_at: session.created_at.to_rfc3339(),
                origin_session_id: Some(session.id.clone()),
                last_issue_number: session.linked_issue_number,
                last_spec_number: session.linked_issue_number.and_then(|number| {
                    crate::scheduler_worker::cached_agent_member_spec_owner(
                        &observed.project_root,
                        number,
                    )
                }),
                last_owner_project_key: Some(source.clone()),
                assignment: Some(AgentMemberAssignment {
                    role: Default::default(),
                    pm_profile_revision: None,
                    project_key: Some(source.clone()),
                    reservation_id: session.id.clone(),
                    session_id: Some(session.id),
                    issue_number: session.linked_issue_number,
                    spec_number: None,
                    delivery_id: None,
                    host_id: crate::process::current_hostname(),
                    host_pid: observed.session.host_pid,
                    host_started_at: crate::process::host_process_start_time(
                        observed.session.host_pid,
                    ),
                    scope: None,
                    restore: None,
                    succeeded_sessions: Vec::new(),
                }),
                traits: Default::default(),
                avatar: Default::default(),
                only_projects: Default::default(),
                left_out: false,
                place: false,
            });
    }
    Ok(members)
}

pub fn read_project_roster(root: &Path, sessions_dir: &Path) -> Result<AgentRoster, String> {
    mutate_project_roster(root, sessions_dir, AgentRosterAction::Read, None)
}

pub fn mutate_project_roster(
    root: &Path,
    sessions_dir: &Path,
    action: AgentRosterAction,
    expected_revision: Option<u64>,
) -> Result<AgentRoster, String> {
    mutate_project_roster_snapshot(root, sessions_dir, action, expected_revision)
        .map(|prefs| prefs.agent_roster.expect("initialized roster"))
}

/// Read the roster and its saved manual candidates from the same locked commit.
pub fn mutate_project_roster_snapshot(
    root: &Path,
    sessions_dir: &Path,
    action: AgentRosterAction,
    expected_revision: Option<u64>,
) -> Result<crate::SchedulerPrefs, String> {
    if matches!(action, AgentRosterAction::SetTuning(_)) {
        return Err("Use the target-only tuning writer".into());
    }
    if let AgentRosterAction::Add {
        agent_id: Some(id), ..
    } = &action
    {
        validate_registration_tool(id)?;
    }
    let path = crate::scheduler_prefs_path_for_repo_path(root);
    let pm_identity = match crate::agent_registry::ensure_current_pm_identity(root, sessions_dir) {
        Ok(registered) => registered,
        // Issue #8533 / #8551 AC-5: a PM whose project attribution no longer
        // matches must not take the members down with it. Reading still lists
        // them from the record the project already has (the Monitor source,
        // or the registry for a PM-only project); every change stays refused
        // until the PM is repaired.
        Err(error) if matches!(action, AgentRosterAction::Read) => {
            tracing::warn!(target: "gwt.agents", project_root = %root.display(), %error, "PM identity is unavailable; listing the roster without it");
            !path.exists()
        }
        Err(error) => return Err(error.to_string()),
    };
    if pm_identity && !path.exists() {
        return crate::agent_registry::mutate_pm_selection(
            &gwt_core::paths::project_scope_hash(root),
            action,
            expected_revision,
        )
        .map_err(|error| error.to_string());
    }
    crate::agent_registry::ensure_active_for_project(root).map_err(|error| error.to_string())?;
    if matches!(
        action,
        AgentRosterAction::Add { .. }
            | AgentRosterAction::SetPmEligibility { .. }
            | AgentRosterAction::SelectPm { .. }
            | AgentRosterAction::Move { .. }
            | AgentRosterAction::Remove { .. }
            | AgentRosterAction::SetTraits { .. }
            | AgentRosterAction::SetAvatar { .. }
    ) {
        return crate::agent_registry::mutate_pm_selection(
            &gwt_core::paths::project_scope_hash(root),
            action,
            expected_revision,
        )
        .map_err(|error| error.to_string());
    }
    let seed = initial_project_members(root, &path, sessions_dir)?;
    let dead = dead_project_assignments(root, &path, sessions_dir)?;
    let (prefs, ()) =
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            ensure_roster(root, prefs, &path, &seed, sessions_dir, None)
                .map_err(std::io::Error::other)?;
            let (dead, waiting) = settle_dead_assignments(prefs, &dead);
            let default_tool = prefs
                .launch_profile_pool()
                .first()
                .map(|profile| profile.agent_id.clone())
                .unwrap_or_else(|| "codex".into());
            let roster = prefs.agent_roster.as_mut().expect("initialized roster");
            if expected_revision.is_some_and(|expected| expected != roster.revision) {
                return Err(std::io::Error::other(
                    "Agent roster changed; reload before retrying",
                ));
            }
            let before = roster.clone();
            for member in &mut roster.members {
                if member
                    .assignment
                    .as_ref()
                    .is_some_and(|assignment| dead.contains(assignment))
                {
                    member.assignment = None;
                }
                if let Some(assignment) = member.assignment.as_mut().filter(|assignment| {
                    !assignment.is_waiting_seat() && waiting.contains(assignment)
                }) {
                    assignment.restore = assignment.seat_session().map(|id| SeatRestore {
                        session_id: id.to_string(),
                        state: SeatRestoreState::Waiting,
                    });
                    assignment.session_id = assignment.seat_session().map(str::to_string);
                    // The wait outlasts the runtime record that showed whose it is.
                    if !assignment.host_id.is_empty() {
                        assignment.host_id = crate::process::current_hostname();
                    }
                }
            }
            apply_roster_action(
                roster,
                &history_for_prefs(&path).map_err(std::io::Error::other)?,
                &default_tool,
                action,
            )?;
            if *roster != before {
                roster.revision = roster
                    .revision
                    .checked_add(1)
                    .ok_or_else(|| std::io::Error::other("Agent roster revision exhausted"))?;
            }
            prefs.max_active_agents = roster.enabled_count();
            Ok(())
        })
        .map_err(|error| error.to_string())?;
    drop(dead);
    Ok(prefs)
}

pub(crate) fn apply_roster_action(
    roster: &mut AgentRoster,
    history: &Path,
    default_tool: &str,
    action: AgentRosterAction,
) -> std::io::Result<()> {
    match action {
        AgentRosterAction::Read => {}
        AgentRosterAction::Add {
            ref agent_id,
            ref name,
            pm_eligible,
            ..
        } => {
            roster
                .add(
                    history,
                    Some(
                        canonical_tool(agent_id.as_deref().unwrap_or(default_tool))
                            .map_err(std::io::Error::other)?,
                    ),
                    name.as_deref(),
                )
                .map_err(std::io::Error::other)?;
            roster.members.last_mut().expect("added member").pm_eligible = pm_eligible;
        }
        AgentRosterAction::Resize { size } => {
            validate_requested_roster_size(size).map_err(std::io::Error::other)?;
            roster
                .resize(size, history, default_tool)
                .map_err(std::io::Error::other)?;
        }
        AgentRosterAction::Rename {
            ref member_id,
            ref name,
        } => {
            let index = roster
                .members
                .iter()
                .position(|member| member.agent_member_id == *member_id)
                .ok_or_else(|| std::io::Error::other("Agent member no longer exists"))?;
            let name = name.trim();
            if name.is_empty() {
                return Err(std::io::Error::other("Enter a display name"));
            }
            if roster.members.iter().enumerate().any(|(other, member)| {
                other != index && member.name.trim().to_lowercase() == name.to_lowercase()
            }) {
                return Err(std::io::Error::other("This name is already registered"));
            }
            if roster.members[index].name != name {
                remember(history, &HashSet::from([name.to_string()]))
                    .map_err(std::io::Error::other)?;
                roster.members[index].name = name.to_string();
            }
        }
        AgentRosterAction::Move {
            ref member_id,
            direction,
        } => {
            let index = roster
                .members
                .iter()
                .position(|member| member.agent_member_id == *member_id)
                .ok_or_else(|| std::io::Error::other("Agent member no longer exists"))?;
            let target = match direction {
                RosterMoveDirection::Up => index
                    .checked_sub(1)
                    .ok_or_else(|| std::io::Error::other("This member is already first"))?,
                RosterMoveDirection::Down => index + 1,
            };
            if target >= roster.members.len() {
                return Err(std::io::Error::other("This member is already last"));
            }
            if roster.members[index].traits.dedicated_pm
                || roster.members[target].traits.dedicated_pm
            {
                return Err(io::Error::other(
                    "The dedicated Project Manager stays first",
                ));
            }
            roster.members.swap(index, target);
        }
        AgentRosterAction::SetTraits { member_id, traits } => {
            let traits = traits.normalized().map_err(std::io::Error::other)?;
            let member = roster
                .members
                .iter_mut()
                .find(|member| member.agent_member_id == member_id)
                .ok_or_else(|| std::io::Error::other("Agent member no longer exists"))?;
            if member.traits.dedicated_pm != traits.dedicated_pm
                || (traits.dedicated_pm && traits.preset_kind.is_some())
            {
                return Err(io::Error::other(
                    "The dedicated Project Manager role is fixed",
                ));
            }
            member.traits = traits;
        }
        AgentRosterAction::SetAvatar { member_id, avatar } => {
            let avatar = avatar.validated().map_err(std::io::Error::other)?;
            roster
                .members
                .iter_mut()
                .find(|member| member.agent_member_id == member_id)
                .ok_or_else(|| std::io::Error::other("Agent member no longer exists"))?
                .avatar = avatar;
        }
        AgentRosterAction::SetPmEligibility { .. }
        | AgentRosterAction::SelectPm { .. }
        | AgentRosterAction::Remove { .. }
        | AgentRosterAction::SetTuning(_) => {
            unreachable!("registry-only action")
        }
    }
    Ok(())
}

/// What `assignment_is_busy` knows before it observes the Session's processes.
enum AssignmentBusyProbe {
    Decided(bool),
    Observe(Box<gwt_agent::Session>),
}

fn assignment_busy_probe(
    root: &Path,
    assignment: &AgentMemberAssignment,
    sessions_dir: &Path,
) -> AssignmentBusyProbe {
    use AssignmentBusyProbe::{Decided, Observe};
    if !assignment_belongs_to(root, assignment) {
        return Decided(true);
    }
    if !assignment.is_from_this_machine(sessions_dir) {
        return Decided(true);
    }
    let Some(session_id) = &assignment.session_id else {
        return Decided(
            crate::process::is_host_process_alive(assignment.host_pid)
                && assignment.host_started_at.is_none_or(|started| {
                    crate::process::host_process_start_time(assignment.host_pid)
                        .is_none_or(|current| current == started)
                }),
        );
    };
    match gwt_agent::Session::load(&sessions_dir.join(format!("{session_id}.toml"))) {
        Ok(session) if session.id == *session_id => {
            if gwt_core::paths::project_scope_hash(
                session
                    .project_state_root
                    .as_deref()
                    .unwrap_or(&session.worktree_path),
            ) != gwt_core::paths::project_scope_hash(root)
            {
                return Decided(true);
            }
            Observe(Box::new(session))
        }
        _ => Decided(true),
    }
}

/// A reservation becomes reusable only after exact physical absence is known.
pub(crate) fn assignment_is_busy(
    root: &Path,
    assignment: &AgentMemberAssignment,
    sessions_dir: &Path,
) -> bool {
    match assignment_busy_probe(root, assignment, sessions_dir) {
        AssignmentBusyProbe::Decided(busy) => busy,
        AssignmentBusyProbe::Observe(session) => {
            let observed = crate::session_inventory::observe_session(&session, sessions_dir);
            observed_assignment_is_busy(assignment, &session, &observed, sessions_dir)
        }
    }
}

/// `assignment_is_busy` for each assignment, judged against one process
/// snapshot taken after every Session's sidecars were read.
fn assignments_are_busy(
    root: &Path,
    assignments: &[AgentMemberAssignment],
    sessions_dir: &Path,
) -> Vec<bool> {
    let probes = assignments
        .iter()
        .map(|assignment| assignment_busy_probe(root, assignment, sessions_dir))
        .collect::<Vec<_>>();
    let sessions = probes
        .iter()
        .filter_map(|probe| match probe {
            AssignmentBusyProbe::Observe(session) => Some(&**session),
            AssignmentBusyProbe::Decided(_) => None,
        })
        .collect::<Vec<_>>();
    let mut observed =
        crate::session_inventory::observe_each_session(&sessions, sessions_dir).into_iter();
    probes
        .iter()
        .zip(assignments)
        .map(|(probe, assignment)| match probe {
            AssignmentBusyProbe::Decided(busy) => *busy,
            AssignmentBusyProbe::Observe(session) => observed.next().is_none_or(|observed| {
                observed_assignment_is_busy(assignment, session, &observed, sessions_dir)
            }),
        })
        .collect()
}

fn observed_assignment_is_busy(
    assignment: &AgentMemberAssignment,
    session: &gwt_agent::Session,
    observed: &crate::session_inventory::SessionInventory,
    sessions_dir: &Path,
) -> bool {
    let (sessions, session_id) = (sessions_dir, &session.id);
    if !observed.sessions.is_empty() || !observed.uncertainties.is_empty() {
        return true;
    }
    // The seat already returned to its conversation: the Session kept its last
    // status, and the live host only tried to restore it.
    if assignment.is_waiting_seat() {
        return false;
    }
    // Recoverable PTY errors deliberately retain the Session's last
    // hook status. An exact, exited child is stronger evidence than
    // that status, while an unpublished/preparing launch stays busy.
    let runtime_path =
        gwt_agent::runtime_state_path_for_pid(sessions, assignment.host_pid, session_id);
    if let Ok(runtime) = gwt_agent::SessionRuntimeState::load(&runtime_path) {
        let exact_owner = assignment
            .host_started_at
            .is_some_and(|started| started > 0 && runtime.host_started_at == Some(started));
        let exact_session = gwt_agent::SessionExecutionIdentity::from_session(session)
            .is_ok_and(|identity| runtime.execution_identity == identity);
        let exited_child = runtime
            .child_pid
            .filter(|pid| *pid > 0)
            .zip(runtime.child_started_at.filter(|started| *started > 0))
            .is_some_and(|(pid, started)| {
                !crate::process::exact_pty_process_tree_is_alive(pid, started)
                    && !crate::process::is_host_process_alive(pid)
            });
        let no_launch_in_progress = matches!(
            std::fs::symlink_metadata(gwt_agent::active_launch_handshake_path(
                sessions, session_id
            )),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound
        );
        if exact_owner
            && exact_session
            && runtime.runtime_incarnation.is_some_and(|value| value > 0)
            && exited_child
            && no_launch_in_progress
        {
            return false;
        }
    }
    // A Running Session without child proof can still be preparing.
    if !matches!(
        session.status,
        gwt_agent::AgentStatus::Stopped | gwt_agent::AgentStatus::Interrupted
    ) {
        return crate::process::is_host_process_alive(assignment.host_pid)
            && assignment.host_started_at.is_none_or(|started| {
                crate::process::host_process_start_time(assignment.host_pid)
                    .is_none_or(|current| current == started)
            });
    }
    false
}

/// Whether an assignment without a live process keeps its member for the
/// conversation it was given (Issue #8949). A conversation that cannot be
/// resumed, or whose window was closed, keeps nobody.
pub(crate) fn assignment_awaits_restore(
    assignment: &AgentMemberAssignment,
    sessions_dir: &Path,
) -> bool {
    if !assignment.is_left_for_restore() {
        return false;
    }
    let Some(id) = assignment.seat_session() else {
        return false;
    };
    let refused = assignment
        .restore
        .as_ref()
        .is_some_and(|seat| seat.state == SeatRestoreState::Refused);
    gwt_agent::Session::load(&sessions_dir.join(format!("{id}.toml"))).is_ok_and(|session| {
        session.id == id
            && !session.review_dispatch
            && (refused || session.restore_window_on_startup)
            && session.exact_resume_session_id().is_some()
            && session.worktree_path.is_dir()
    })
}

struct DeadProjectAssignments {
    /// Assignments nobody runs and nobody waits for.
    assignments: Vec<AgentMemberAssignment>,
    /// Assignments nobody runs, kept for their restore.
    waiting: Vec<AgentMemberAssignment>,
    roster_revision: Option<u64>,
    _leases: gwt_agent::SessionPathLeases,
}

fn path_is_absent(path: &Path) -> std::io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Ok(_) => Ok(false),
        Err(error) => Err(error),
    }
}

// The caller keeps this Session's path lease through the prefs transaction.
fn missing_session_is_absent(sessions: &Path, id: &str) -> std::io::Result<bool> {
    if !path_is_absent(&sessions.join(format!("{id}.toml")))?
        || !path_is_absent(&gwt_agent::active_launch_handshake_path(sessions, id))?
    {
        return Ok(false);
    }
    for sidecar in gwt_agent::runtime_sidecars::runtime_sidecars(sessions, id)? {
        if !path_is_absent(&sidecar.path)? && !runtime_sidecar_proves_exit(&sidecar.path) {
            return Ok(false);
        }
    }
    Ok(true)
}

// Issue #7351: a vanished window can leave its runtime sidecar behind. Only a
// readable, published sidecar whose exact PTY child has exited stops fencing
// the reservation; unreadable, legacy or still-live evidence keeps it busy.
fn runtime_sidecar_proves_exit(path: &Path) -> bool {
    let Ok(runtime) = gwt_agent::SessionRuntimeState::load(path) else {
        return false;
    };
    runtime.runtime_incarnation.is_some_and(|value| value > 0)
        && runtime
            .child_pid
            .filter(|pid| *pid > 0)
            .zip(runtime.child_started_at.filter(|started| *started > 0))
            .is_some_and(|(pid, started)| {
                !crate::process::exact_pty_process_tree_is_alive(pid, started)
                    && !crate::process::is_host_process_alive(pid)
            })
}

fn dead_project_assignments(
    root: &Path,
    path: &Path,
    sessions_dir: &Path,
) -> Result<DeadProjectAssignments, String> {
    let prefs = crate::load_scheduler_prefs(path).map_err(|error| error.to_string())?;
    let roster_revision = prefs.agent_roster.as_ref().map(|roster| roster.revision);
    let assignments: Vec<_> = prefs
        .agent_roster
        .into_iter()
        .flat_map(|roster| roster.members)
        .filter_map(|member| member.assignment)
        .filter(|assignment| {
            assignment.role != AgentAssignmentRole::Pm && assignment_belongs_to(root, assignment)
        })
        .collect();
    // Missing recovery is deferred inside an existing Session operation;
    // Session leases always precede the prefs writer lock.
    let local = |assignment: &AgentMemberAssignment| assignment.is_from_this_machine(sessions_dir);
    let recover_missing = !gwt_agent::current_thread_holds_session_lease();
    let ids: std::collections::BTreeSet<_> = assignments
        .iter()
        .filter(|assignment| recover_missing && local(assignment))
        .filter_map(|assignment| assignment.session_id.as_ref())
        .filter(|id| path_is_absent(&sessions_dir.join(format!("{id}.toml"))).unwrap_or(false))
        .cloned()
        .collect();
    let leases = gwt_agent::acquire_session_path_leases(
        sessions_dir,
        &ids.iter().map(String::as_str).collect::<Vec<_>>(),
    )
    .map_err(|error| error.to_string())?;
    let busy = assignments_are_busy(root, &assignments, sessions_dir);
    let (waiting, assignments) = assignments
        .into_iter()
        .zip(busy)
        .filter(|(assignment, busy)| {
            !busy
                || local(assignment)
                    && assignment.session_id.as_ref().is_some_and(|id| {
                        ids.contains(id)
                            && missing_session_is_absent(sessions_dir, id).unwrap_or(false)
                    })
        })
        .map(|(assignment, _)| assignment)
        .partition(|assignment| assignment_awaits_restore(assignment, sessions_dir));
    Ok(DeadProjectAssignments {
        assignments,
        waiting,
        roster_revision,
        _leases: leases,
    })
}

fn unpinned_dead_assignments(
    prefs: &crate::SchedulerPrefs,
    dead: &[AgentMemberAssignment],
) -> Vec<AgentMemberAssignment> {
    // Save-and-return needs the exact release as well as physical exit.
    // Recheck under the writer lock in case the pin appeared after observation.
    dead.iter()
        .filter(|assignment| {
            !prefs.agent_switch_intents.values().any(|intent| {
                intent.has_admission_pin()
                    && (intent.request.disposition
                        == crate::scheduler::AgentSwitchDisposition::SaveAndReturn
                        || !intent.runtime_exit_confirmed)
                    && intent.source.assignment.is_same_reservation(assignment)
            })
        })
        .cloned()
        .collect()
}

/// Split the observed assignments under the writer lock into those to free and
/// those kept for a restore. A switch decides about its source by itself.
fn settle_dead_assignments(
    prefs: &crate::SchedulerPrefs,
    observed: &DeadProjectAssignments,
) -> (Vec<AgentMemberAssignment>, Vec<AgentMemberAssignment>) {
    let (switching, waiting): (Vec<_>, Vec<_>) =
        observed.waiting.iter().cloned().partition(|assignment| {
            prefs.agent_switch_intents.values().any(|intent| {
                intent.has_admission_pin()
                    && intent.source.assignment.is_same_reservation(assignment)
            })
        });
    let mut dead = observed.assignments.clone();
    dead.extend(switching);
    (unpinned_dead_assignments(prefs, &dead), waiting)
}

/// History supplies a preference, never evidence that a member is idle.
pub(crate) fn previous_spec_members(
    root: &Path,
    sessions_dir: &Path,
    requested: &std::collections::BTreeSet<u64>,
) -> std::collections::BTreeMap<u64, String> {
    resolve_spec_history(root, sessions_dir, requested, |issue| {
        Ok(crate::scheduler_worker::cached_agent_member_spec_owner(
            root, issue,
        ))
    })
    .unwrap_or_default()
    .into_iter()
    .filter_map(|(spec, member)| member.map(|id| (spec, id)))
    .collect()
}

/// A missing key means no prior assignment. None means the newest matching
/// Session could not be resolved: never substitute an older owner for it.
pub(crate) fn resolve_spec_history(
    root: &Path,
    sessions_dir: &Path,
    requested: &std::collections::BTreeSet<u64>,
    mut owner_for: impl FnMut(u64) -> io::Result<Option<u64>>,
) -> io::Result<std::collections::BTreeMap<u64, Option<String>>> {
    if requested.is_empty() {
        return Ok(Default::default());
    }
    let sessions = gwt_agent::session_ledger::load_sessions_shared(sessions_dir)?;
    let mut member_snapshot = None;
    let normalized = |path: &Path| dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let project_root = normalized(root);
    let repo_hash = gwt_core::repo_hash::detect_repo_hash(root);
    let mut specs = std::collections::HashMap::new();
    let mut history = std::collections::BTreeMap::new();
    for session in sessions {
        if session
            .agent_member_id
            .as_ref()
            .is_some_and(|id| id.is_empty())
        {
            continue;
        }
        let Some(issue) = session.linked_issue_number else {
            continue;
        };
        if session.review_dispatch
            || crate::pm_registry::is_canonical_pm_worktree(&session.worktree_path)
            || (!repo_hash
                .as_ref()
                .is_some_and(|hash| session.repo_hash.as_deref() == Some(hash.as_str()))
                && normalized(
                    session
                        .project_state_root
                        .as_deref()
                        .unwrap_or(&session.worktree_path),
                ) != project_root)
        {
            continue;
        }
        let owner = if requested.contains(&issue) {
            Some(issue)
        } else {
            match specs.entry(issue) {
                std::collections::hash_map::Entry::Occupied(owner) => *owner.get(),
                std::collections::hash_map::Entry::Vacant(slot) => *slot.insert(owner_for(issue)?),
            }
        };
        if let Some(owner) = owner.filter(|owner| requested.contains(owner)) {
            let member = match member_snapshot
                .get_or_insert_with(crate::agent_registry::SessionMemberSnapshot::load)
            {
                Ok(snapshot) => match snapshot.resolve_session(&session) {
                    Ok(None) => continue,
                    Ok(member) => member,
                    Err(_) => None,
                },
                Err(_) => None,
            };
            let candidate = (session.created_at, session.id.clone(), member);
            if history
                .get(&owner)
                .is_none_or(|existing| &candidate > existing)
            {
                history.insert(owner, candidate);
            }
        }
    }
    Ok(history
        .into_iter()
        .map(|(spec, (_, _, member))| (spec, member))
        .collect())
}

fn previous_spec_member(root: &Path, sessions_dir: &Path, spec_number: u64) -> Option<String> {
    previous_spec_members(
        root,
        sessions_dir,
        &std::collections::BTreeSet::from([spec_number]),
    )
    .remove(&spec_number)
}

/// Reserve one exact assignment; retries reuse the delivery's existing member.
pub fn reserve_project_member(
    root: &Path,
    sessions_dir: &Path,
    reservation_id: &str,
    issue_number: Option<u64>,
    spec_number: Option<u64>,
    delivery_id: Option<&str>,
    inherited_member_id: Option<&str>,
) -> Result<AgentMember, String> {
    reserve_project_member_inner(
        root,
        sessions_dir,
        reservation_id,
        issue_number,
        spec_number,
        delivery_id,
        inherited_member_id,
        None,
        None,
        None,
    )
}

/// The materialized tool and selected registered person must agree at reservation.
#[allow(clippy::too_many_arguments)]
pub fn reserve_project_member_for_agent(
    root: &Path,
    sessions_dir: &Path,
    reservation_id: &str,
    issue_number: Option<u64>,
    spec_number: Option<u64>,
    delivery_id: Option<&str>,
    inherited_member_id: Option<&str>,
    requested_tool: &str,
    selected_member_id: Option<&str>,
) -> Result<AgentMember, String> {
    reserve_project_member_inner(
        root,
        sessions_dir,
        reservation_id,
        issue_number,
        spec_number,
        delivery_id,
        inherited_member_id,
        Some(requested_tool),
        selected_member_id,
        None,
    )
}

/// Reserve an existing member only from the exact persisted Session being restored.
/// Future configuration never changes the provider of an existing conversation.
pub fn reserve_project_member_for_session(
    root: &Path,
    sessions_dir: &Path,
    reservation_id: &str,
    issue_number: Option<u64>,
    spec_number: Option<u64>,
    session: &gwt_agent::Session,
) -> Result<AgentMember, String> {
    reserve_project_member_for_session_delivery(
        root,
        sessions_dir,
        reservation_id,
        issue_number,
        spec_number,
        session,
        None,
    )
}

pub(crate) fn reserve_project_member_for_session_delivery(
    root: &Path,
    sessions_dir: &Path,
    reservation_id: &str,
    issue_number: Option<u64>,
    spec_number: Option<u64>,
    session: &gwt_agent::Session,
    delivery_id: Option<&str>,
) -> Result<AgentMember, String> {
    crate::agent_registry::ensure_active_for_project(root).map_err(|error| error.to_string())?;
    gwt_agent::with_session_path_lease(sessions_dir, &session.id, |state| {
        let gwt_agent::SessionPathState::Present(saved) = state else {
            return Err(std::io::Error::other(
                "Exact restored Session is unavailable",
            ));
        };
        if serde_json::to_value(&*saved).ok() != serde_json::to_value(session).ok()
            || !session_belongs_to_project(root, session)
        {
            return Err(std::io::Error::other(
                "Exact restored Session changed or belongs to another project",
            ));
        }
        let member = registered_session_member_id(session)
            .map_err(std::io::Error::other)?
            .ok_or_else(|| {
                std::io::Error::other("Exact restored Session has no registered member")
            })?;
        reserve_project_member_inner(
            root,
            sessions_dir,
            reservation_id,
            issue_number,
            spec_number,
            delivery_id,
            Some(&member),
            Some(session.agent_id.command()),
            None,
            Some(session),
        )
        .map_err(std::io::Error::other)
    })
    .map_err(|error| error.to_string())
}

/// Reviews never consume an implementation delivery or change SPEC affinity.
/// Read history outside the writer lock, then fence intervening assignments
/// with the roster revision. Missing evidence leaves the standalone review.
pub(crate) fn reserve_review_member(
    root: &Path,
    sessions: &Path,
    reservation: &str,
    issue: u64,
    tool: &str,
    active: &HashSet<String>,
) -> Option<AgentMember> {
    let path = crate::scheduler_prefs_path_for_repo_path(root);
    let before = crate::load_scheduler_prefs(&path).ok()?.agent_roster?;
    let snapshot = crate::agent_registry::SessionMemberSnapshot::load().ok()?;
    let mut excluded = HashSet::new();
    // The presentation ledger tolerates corrupt files. A skipped record could
    // be an earlier implementer, so require every Session candidate to parse.
    for entry in std::fs::read_dir(sessions).ok()? {
        let file = entry.ok()?.path();
        if file.extension().is_none_or(|ext| ext != "toml")
            || file.file_name()?.to_str()?.starts_with('.')
        {
            continue;
        }
        if !file.symlink_metadata().ok()?.is_file() {
            return None;
        }
        let session = gwt_agent::Session::load(&file).ok()?;
        if file.file_stem()?.to_str()? != session.id {
            return None;
        }
        if session.linked_issue_number != Some(issue)
            || session.review_dispatch
            || crate::pm_registry::is_canonical_pm_worktree(&session.worktree_path)
            || !session_belongs_to_project(root, &session)
        {
            continue;
        }
        match snapshot.session_member(&session).ok()? {
            SessionMember::Registered(member) => excluded.insert(member),
            // Nobody registered did it, so nobody has to be kept out.
            SessionMember::Unregistered => continue,
            SessionMember::Unrecorded => return None,
        };
    }
    if excluded.is_empty()
        || before
            .members
            .iter()
            .any(|m| m.last_issue_number == Some(issue) && !excluded.contains(&m.agent_member_id))
    {
        return None;
    }
    let host = crate::process::current_hostname();
    let tool = canonical_tool(tool).ok()?;
    let (_, member) = crate::try_mutate_scheduler_prefs(&path, |prefs| {
        let roster = prefs
            .agent_roster
            .as_ref()
            .filter(|r| **r == before)
            .ok_or_else(|| io::Error::other("Review roster changed"))?;
        let index = roster
            .members
            .iter()
            .position(|m| {
                let id = &m.agent_member_id;
                m.assignment.is_none()
                    && m.implementation_eligible()
                    && !excluded.contains(id)
                    && ensure_available_initial(&m.name, active).is_ok()
                    && prefs.environment_allows_tool(&tool)
                    && (m.agent_id.as_ref() == Some(&tool) || prefs.environment_lists_tool(&tool))
                    && !prefs
                        .agent_issue_schedule
                        .reservations
                        .iter()
                        .any(|r| &r.agent_member_id == id)
                    && !prefs
                        .pending_launch_deliveries
                        .iter()
                        .any(|p| p.agent_member_id.as_ref() == Some(id))
                    && prefs
                        .agent_switch_admission_exclusion_except(None, id, false, &host, None)
                        .is_none()
            })
            .ok_or_else(|| io::Error::other("No independent idle reviewer"))?;
        let roster = prefs.agent_roster.as_mut().expect("checked roster");
        roster.revision = roster
            .revision
            .checked_add(1)
            .ok_or_else(|| io::Error::other("Agent roster revision exhausted"))?;
        let member = &mut roster.members[index];
        member.assignment = Some(AgentMemberAssignment {
            role: AgentAssignmentRole::Review,
            pm_profile_revision: None,
            project_key: Some(gwt_core::paths::project_scope_hash(root).to_string()),
            reservation_id: reservation.to_owned(),
            session_id: None,
            issue_number: Some(issue),
            spec_number: None,
            delivery_id: None,
            host_id: host,
            host_pid: std::process::id(),
            host_started_at: crate::process::host_process_start_time(std::process::id()),
            scope: None,
            restore: None,
            succeeded_sessions: Vec::new(),
        });
        Ok(member.clone())
    })
    .ok()?;
    Some(member)
}

fn session_belongs_to_project(root: &Path, session: &gwt_agent::Session) -> bool {
    let expected = gwt_core::paths::project_scope_hash(root);
    if session.project_state_root.is_none() && !session.worktree_path.exists() {
        // A worktree that was cleaned up cannot be asked any more, so what was
        // recorded while it was there decides alone.
        return session.repo_hash.as_deref() == Some(expected.as_str());
    }
    session
        .repo_hash
        .as_deref()
        .is_none_or(|key| key == expected.as_str())
        && gwt_core::paths::project_scope_hash(
            session
                .project_state_root
                .as_deref()
                .unwrap_or(&session.worktree_path),
        ) == expected
}

/// Why no agent can start: every place is taken.
pub const NO_FREE_PLACE: &str = "As many tasks run now as this computer is set to. Start this one after another ends, or raise \"Tasks at once\" in gwt settings.";

#[allow(clippy::too_many_arguments)]
fn reserve_project_member_inner(
    root: &Path,
    sessions_dir: &Path,
    reservation_id: &str,
    issue_number: Option<u64>,
    spec_number: Option<u64>,
    delivery_id: Option<&str>,
    inherited_member_id: Option<&str>,
    requested_tool: Option<&str>,
    selected_member_id: Option<&str>,
    restored_session: Option<&gwt_agent::Session>,
) -> Result<AgentMember, String> {
    crate::agent_registry::ensure_active_for_project(root).map_err(|error| error.to_string())?;
    let inherited = inherited_member_id
        .map(|id| crate::agent_registry::resolve_member_id(root, id))
        .transpose()
        .map_err(|error| error.to_string())?;
    let selected = selected_member_id
        .map(|id| crate::agent_registry::resolve_member_id(root, id))
        .transpose()
        .map_err(|error| error.to_string())?;
    let inherited_member_id = inherited.as_deref();
    let selected_member_id = selected.as_deref();
    let requested_tool = requested_tool.map(canonical_tool).transpose()?;
    // Issue #7647: `listed` is set when the requested tool is one of the
    // project's environments, which any registered agent may start with.
    let matches_tool = |member: &AgentMember, listed: bool| {
        member.implementation_eligible()
            && requested_tool.as_ref().is_none_or(|tool| {
                listed
                    || member.agent_id.as_ref() == Some(tool)
                    || restored_session.is_some_and(|session| {
                        inherited_member_id == Some(member.agent_member_id.as_str())
                            && session.agent_id.command() == tool
                    })
            })
            && selected_member_id.is_none_or(|id| member.agent_member_id == id)
    };
    let path = crate::scheduler_prefs_path_for_repo_path(root);
    let host = crate::process::current_hostname();
    let seed = initial_project_members(root, &path, sessions_dir)?;
    // The scheduled choice falls back to the selected ID, so neither an
    // inherited nor an explicitly selected member can use the history fallback.
    let historical_member = if inherited_member_id.is_none() && selected_member_id.is_none() {
        spec_number.and_then(|spec| previous_spec_member(root, sessions_dir, spec))
    } else {
        None
    };
    // A replacement materializer keeps the member but may choose a different
    // tool. Record only this attempt's choice and notify on its ACK.
    let record_switch = |prefs: &mut crate::SchedulerPrefs| -> io::Result<()> {
        if let (Some(number), Some(delivery), Some(tool)) =
            (issue_number, delivery_id, requested_tool.as_deref())
        {
            if let Some(index) = prefs.pending_launch_deliveries.iter().position(|pending| {
                pending.issue_number == number && pending.delivery_id == delivery
            }) {
                let store = crate::execution_environments::load_for_work()?;
                prefs.pending_launch_deliveries[index].environment_switch =
                    prefs.environment_switch(&store, number, tool);
            }
        }
        Ok(())
    };
    let dead = dead_project_assignments(root, &path, sessions_dir)?;
    let (_, member) = crate::try_mutate_scheduler_prefs(&path, |prefs| {
        // No place of the roster is one of another company or of a local model:
        // only the account is.
        let own_tool = requested_tool.as_deref().filter(|tool| !runs_on_a_server(tool));
        ensure_roster(root, prefs, &path, &seed, sessions_dir, own_tool).map_err(std::io::Error::other)?;
        use crate::scheduler::AgentSwitchStage;
        let resume = if let Some(intent) =
            issue_number.and_then(|number| prefs.saved_switch_resume(number))
        {
            let delivery_id = delivery_id.ok_or_else(|| {
                std::io::Error::other("Saved Work is waiting for its Issues Monitor delivery")
            })?;
            if prefs.agent_roster.as_ref().map(|roster| roster.revision) != dead.roster_revision {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "Saved Work roster changed during admission; retry with current roster",
                ));
            }
            let confirmed_delivery = prefs.pending_launch_deliveries.iter().any(|pending| {
                Some(pending.issue_number) == issue_number
                    && pending.delivery_id == delivery_id
                    && pending.agent_member_id.as_deref() == Some(&intent.request.member_id)
                    && pending.materializer_id.is_some()
                    && pending.materializer_pid.is_some_and(|pid| pid != 0)
                    && prefs.claim_identities.iter().any(|claim| {
                        claim.issue_number == pending.issue_number
                            && claim.claim_id == pending.claim_id
                            && claim.owner == pending.claim_owner
                    })
            });
            if !prefs.enabled || !confirmed_delivery
                || intent.source.assignment.host_id != host
                || !intent.runtime_exit_confirmed
                || intent.checkpoint.is_none()
                || intent.resume_condition.is_none()
                || intent.source_agent_id.as_ref() != requested_tool.as_ref()
                || restored_session.is_none_or(|session| {
                    intent.source.assignment.session_id.as_deref() != Some(&session.id)
                })
                || inherited_member_id != Some(intent.request.member_id.as_str())
                || selected_member_id.is_some_and(|id| id != intent.request.member_id)
                || (intent.stage == AgentSwitchStage::Resuming
                    && intent.resume_delivery_id.as_deref() != Some(delivery_id))
            {
                return Err(std::io::Error::other("Saved Work resume admission changed"));
            }
            Some((intent.request.operation_id.clone(), intent.request.member_id.clone()))
        } else {
            None
        };
        let inherited_member_id = resume.as_ref().map(|(_, member)| member.as_str()).or(inherited_member_id);
        let (dead, waiting) = settle_dead_assignments(prefs, &dead);
        let listed = requested_tool.as_deref().is_some_and(|tool| prefs.environment_lists_tool(tool));
        let matches_tool = |member: &AgentMember| matches_tool(member, listed);
        let runs = |profile: &crate::SchedulerLaunchProfile, tool: &String| listed || &profile.agent_id == tool;
        if !listed && selected_member_id.is_some_and(|id| {
            !requested_tool.as_ref().is_some_and(|tool| {
                prefs.launch_profile_pool().iter().any(|profile| {
                    profile.agent_member_id.as_deref() == Some(id) && runs(profile, tool)
                }) || prefs.member_launch_candidate(id, issue_number).is_some_and(|profile| runs(&profile, tool))
            })
        }) {
            return Err(std::io::Error::other("Selected registered Agent profile changed; wait and reload before launching"));
        }
        let selected_member_id = selected_member_id.map(str::to_string).or_else(|| requested_tool.as_ref().filter(|_| restored_session.is_none()).and_then(|tool| prefs.launch_profile_pool().into_iter()
            .find(|profile| runs(profile, tool) && profile.agent_member_id.as_ref().is_some_and(|id| prefs.agent_roster.as_ref().is_some_and(|roster| roster.members.iter().any(|member| &member.agent_member_id == id && member.assignment.is_none()))))
            .or_else(|| prefs.launch_profile_pool().into_iter().find(|profile| runs(profile, tool)))
            .and_then(|profile| profile.agent_member_id)));
        let switch_exclusions: std::collections::BTreeMap<_, _> = prefs.agent_roster.as_ref().expect("initialized roster").members.iter().filter_map(|member| {
            prefs.agent_switch_admission_exclusion_except(issue_number, &member.agent_member_id,
                inherited_member_id == Some(member.agent_member_id.as_str()), &host,
                resume.as_ref().map(|(operation, _)| operation.as_str()))
                .map(|reason| (member.agent_member_id.clone(), reason))
        }).collect();
        if let Some(reason) = inherited_member_id.and_then(|member| switch_exclusions.get(member)) {
            return Err(std::io::Error::other(reason.clone()));
        }
        let alongside = delivery_id.is_some_and(|id| prefs.is_alongside_reservation(id));
        let selected_member_id_given = selected.is_some();
        let nominated: std::collections::BTreeSet<_> = prefs.agent_roster.as_ref().expect("initialized roster").members.iter()
            .filter(|member| prefs.member_nominated_elsewhere(&member.agent_member_id, delivery_id))
            .map(|member| member.agent_member_id.clone())
            .collect();
        let roster = prefs.agent_roster.as_mut().expect("initialized roster");
        // Issue #8949: the same conversation continues under the reservation
        // its member already holds.
        let seat = restored_session.filter(|_| resume.is_none()).and_then(|session| {
            roster.members.iter().position(|member| {
                inherited_member_id == Some(member.agent_member_id.as_str())
                    && member.assignment.as_ref().is_some_and(|assignment| {
                        assignment.role == AgentAssignmentRole::Implementation
                            && assignment_belongs_to(root, assignment)
                            && assignment.seat_session() == Some(session.id.as_str())
                            && issue_number
                                .is_none_or(|number| assignment.issue_number == Some(number))
                    })
            })
        });
        if let Some(index) = seat {
            let member = &mut roster.members[index];
            let assignment = member.assignment.as_mut().expect("matched seat");
            let session_id = assignment.seat_session().expect("matched seat").to_string();
            let idle = dead.contains(assignment) || waiting.contains(assignment);
            if !idle
                && !(assignment.session_id.is_none()
                    && assignment.reservation_id == reservation_id
                    && assignment.host_pid == std::process::id())
            {
                return Err(std::io::Error::other(
                    "This conversation is already open or being restored",
                ));
            }
            if idle {
                assignment.restore = Some(SeatRestore {
                    session_id,
                    state: SeatRestoreState::Opening,
                });
                assignment.session_id = None;
                assignment.host_id = host.clone();
                assignment.host_pid = std::process::id();
                assignment.host_started_at =
                    crate::process::host_process_start_time(std::process::id());
                if let Some(delivery) = delivery_id {
                    assignment.delivery_id = Some(delivery.to_string());
                }
                roster.revision = roster
                    .revision
                    .checked_add(1)
                    .ok_or_else(|| std::io::Error::other("Agent roster revision exhausted"))?;
            }
            let result = roster.members[index].clone();
            prefs.abandon_agent_switch_for_source_resume(issue_number, &result.agent_member_id, true, &host);
            record_switch(prefs)?;
            return Ok(result);
        }
        let existing = roster.members.iter().position(|member| {
            member.assignment.as_ref().is_some_and(|assignment| {
                assignment_belongs_to(root, assignment)
                    && (assignment.reservation_id == reservation_id
                    || delivery_id.is_some_and(|id| assignment.delivery_id.as_deref() == Some(id)))
            })
        });
        if let Some(index) = existing {
            if !matches_tool(&roster.members[index]) {
                return Err(std::io::Error::other("Exact Agent reservation has a different registered person or fixed tool; waiting instead of switching tools"));
            }
            if let Some(reason) = switch_exclusions.get(&roster.members[index].agent_member_id) {
                return Err(std::io::Error::other(reason.clone()));
            }
            let assignment = roster.members[index]
                .assignment
                .as_mut()
                .expect("matched assignment");
            if assignment.issue_number != issue_number {
                return Err(std::io::Error::other(
                    "Agent reservation belongs to another Issue",
                ));
            }
            if dead.contains(assignment) || waiting.contains(assignment) {
                // A replay keeps its member but changes the reservation token,
                // fencing late failure/ACK callbacks from the old materializer.
                assignment.reservation_id = reservation_id.to_string();
                assignment.session_id = None;
                assignment.restore = None;
                assignment.host_pid = std::process::id();
                assignment.host_id = crate::process::current_hostname();
                assignment.host_started_at =
                    crate::process::host_process_start_time(std::process::id());
                roster.revision = roster
                    .revision
                    .checked_add(1)
                    .ok_or_else(|| std::io::Error::other("Agent roster revision exhausted"))?;
            } else if assignment.host_pid != std::process::id()
                || (!assignment.host_id.is_empty()
                    && assignment.host_id != crate::process::current_hostname())
            {
                return Err(std::io::Error::other(
                    "Agent member is reserved by another host",
                ));
            }
            let result = roster.members[index].clone();
            if resume.is_none() {
                prefs.abandon_agent_switch_for_source_resume(issue_number, &result.agent_member_id, inherited_member_id == Some(result.agent_member_id.as_str()), &host);
            }
            record_switch(prefs)?;
            return Ok(result);
        }
        for member in &mut roster.members {
            if member
                .assignment
                .as_ref()
                .is_some_and(|assignment| dead.contains(assignment))
            {
                member.assignment = None;
            }
        }
        let scheduled = if inherited_member_id.is_none() {
            if issue_number.is_some_and(|number| prefs.agent_issue_schedule.reservations.iter().any(|entry| entry.issue_number == number && entry.host_id != host)) {
                return Err(std::io::Error::other("Issue is scheduled on another host; read issue.monitor.schedule.read on its queue owner"));
            }
            delivery_id.and_then(|id| prefs.pending_launch_deliveries.iter().find(|entry| entry.delivery_id == id && Some(entry.issue_number) == issue_number).and_then(|entry| entry.agent_member_id.clone()))
                // The queue's plan is for its own launch, not for an explicit additional one.
                .or_else(|| if alongside { None } else { prefs.agent_issue_schedule.reservations.iter().find(|entry| Some(entry.issue_number) == issue_number && entry.host_id == host && prefs.terminal_queues.get(&host).is_some_and(|queue| queue.entries.iter().any(|queued| queued.number == entry.issue_number))).map(|entry| entry.agent_member_id.clone()) })
        } else { None }.or(selected_member_id);
        let pinned_elsewhere = |member_id: &str| switch_exclusions.contains_key(member_id) || nominated.contains(member_id) || prefs.pending_launch_deliveries.iter().any(|entry| entry.agent_member_id.as_deref() == Some(member_id) && Some(entry.issue_number) != issue_number);
        // Issue #8949: a waiting seat leaves its member unavailable to other
        // Issues. Launching its own Issue afresh replaces that wait, but takes
        // an idle member first and never by an unnamed additional launch.
        let replaces_wait = |member: &AgentMember| {
            (!alongside || selected_member_id_given)
                && issue_number.is_some()
                && matches_tool(member)
                && !pinned_elsewhere(&member.agent_member_id)
                && member.assignment.as_ref().is_some_and(|assignment| {
                    assignment.issue_number == issue_number && waiting.contains(assignment)
                })
        };
        let replaced = match inherited_member_id.or(scheduled.as_deref()) {
            Some(id) => roster
                .members
                .iter()
                .position(|member| member.agent_member_id == id && replaces_wait(member)),
            None if roster.members.iter().any(|member| {
                matches_tool(member)
                    && member.assignment.is_none()
                    && !pinned_elsewhere(&member.agent_member_id)
            }) =>
            {
                None
            }
            None => roster.members.iter().position(replaces_wait),
        };
        if let Some(index) = replaced {
            roster.members[index].assignment = None;
        }
        if inherited_member_id.is_none()
            && roster
                .members
                .iter()
                .filter(|member| member.assignment.is_some())
                .filter(|member| member.assignment.as_ref().is_some_and(|assignment| assignment.role == AgentAssignmentRole::Implementation))
                .count()
                >= roster.implementation_enabled_count()
        {
            return Err(std::io::Error::other(
                NO_FREE_PLACE,
            ));
        }
        let index = if let Some(member_id) = inherited_member_id {
            roster.members.iter().position(|member| {
                member.agent_member_id == member_id && member.assignment.is_none()
            })
        } else if let Some(member_id) = scheduled.as_deref() {
            Some(roster.members.iter().position(|member| member.agent_member_id == member_id && matches_tool(member) && member.assignment.is_none() && !pinned_elsewhere(&member.agent_member_id)).ok_or_else(|| std::io::Error::other(format!("Scheduled Agent {member_id} is not idle and eligible on this host; read issue.monitor.schedule.read and wait or reassign")))?)
        } else {
            roster
                .members
                .iter()
                .position(|member| {
                    matches_tool(member)
                        && member.assignment.is_none()
                        && !pinned_elsewhere(&member.agent_member_id)
                        && historical_member.as_deref() == Some(member.agent_member_id.as_str())
                })
                .or_else(|| {
                    // Only fall back to member records when Session history has no owner.
                    if historical_member.is_some() {
                        return None;
                    }
                    roster.members.iter().position(|member| {
                        matches_tool(member)
                            && member.assignment.is_none()
                            && !pinned_elsewhere(&member.agent_member_id)
                            && spec_number.is_some()
                            && member.last_spec_number == spec_number
                            && member.last_owner_project_key.as_deref().is_none_or(|key| {
                                key == gwt_core::paths::project_scope_hash(root).as_str()
                            })
                    })
                })
                .or_else(|| {
                    roster
                        .members
                        .iter()
                        .position(|member| matches_tool(member) && member.assignment.is_none() && !pinned_elsewhere(&member.agent_member_id))
                })
        }
        .ok_or_else(|| std::io::Error::other(NO_IDLE_MEMBER))?;
        if !matches_tool(&roster.members[index]) {
            return Err(std::io::Error::other("Selected Agent has a different registered person or fixed tool; waiting for its exact registered profile"));
        }
        let member = &mut roster.members[index];
        member.assignment = Some(AgentMemberAssignment {
            role: Default::default(),
            pm_profile_revision: None,
            project_key: Some(gwt_core::paths::project_scope_hash(root).to_string()),
            reservation_id: reservation_id.to_string(),
            session_id: None,
            issue_number,
            spec_number,
            delivery_id: delivery_id.map(str::to_string),
            host_id: crate::process::current_hostname(),
            host_pid: std::process::id(),
            host_started_at: crate::process::host_process_start_time(std::process::id()),
scope: None,
restore: None,
succeeded_sessions: Vec::new(),
});
        member.last_issue_number = issue_number;
        member.last_spec_number = spec_number;
        member.last_owner_project_key = Some(gwt_core::paths::project_scope_hash(root).to_string());
        let result = member.clone();
        roster.revision = roster
            .revision
            .checked_add(1)
            .ok_or_else(|| std::io::Error::other("Agent roster revision exhausted"))?;
        if let Some(number) = issue_number { prefs.agent_issue_schedule.consume(&host, number)?; }
        if let Some((operation, _)) = resume {
            let intent = prefs.agent_switch_intents.get_mut(&operation).expect("checked saved switch");
            if intent.stage != AgentSwitchStage::Returned || intent.resume_delivery_id.is_some() {
                return Err(std::io::Error::other("Saved Work resume already reserved"));
            }
            intent.stage = AgentSwitchStage::Resuming;
            intent.resume_delivery_id = delivery_id.map(str::to_owned);
            intent.reason = None;
        } else {
            prefs.abandon_agent_switch_for_source_resume(issue_number, &result.agent_member_id, inherited_member_id == Some(result.agent_member_id.as_str()), &host);
        }
        record_switch(prefs)?;
        Ok(result)
    })
    .map_err(|error| error.to_string())?;
    drop(dead);
    Ok(member)
}

pub fn bind_project_member_session(
    root: &Path,
    member_id: &str,
    reservation_id: &str,
    session_id: &str,
) -> Result<(), String> {
    if gwt_agent::Session::load(
        &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
    )
    .is_ok_and(|session| crate::pm_registry::is_canonical_pm_worktree(&session.worktree_path))
        || crate::agent_registry::pm_assignment(root, member_id, reservation_id)
            .map_err(|error| error.to_string())?
            .is_some()
    {
        return crate::agent_registry::bind_pm_member_session(
            root,
            member_id,
            reservation_id,
            session_id,
        )
        .map_err(|error| error.to_string());
    }
    let sessions_dir = gwt_core::paths::gwt_sessions_dir();
    let session = gwt_agent::Session::load(&sessions_dir.join(format!("{session_id}.toml"))).ok();
    let resumed = session
        .as_ref()
        .is_some_and(|session| session.session_mode != gwt_agent::SessionMode::Normal);
    // Startup restore opens a new Session for the same explicit launch.
    let restored_from = session.and_then(|session| session.restore_source_session_id);
    update_member_assignment(
        root,
        &sessions_dir,
        member_id,
        reservation_id,
        restored_from.as_deref(),
        resumed,
        |assignment| {
            if let Some(seat) = assignment
                .restore
                .as_ref()
                .filter(|seat| seat.session_id != session_id)
            {
                assignment.succeeded_sessions.push(seat.session_id.clone());
            }
            assignment.session_id = Some(session_id.to_string());
        },
    )
}

/// The Session that took over the assignment `session_id` held, by restoring
/// its conversation (Issue #8949) or by a launch of its Issue (Issue #8986).
/// The replaced one has no authority to record results for it any more.
pub(crate) fn session_successor(root: &Path, session_id: &str) -> io::Result<Option<String>> {
    let prefs = crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(root))?;
    Ok(prefs
        .agent_roster
        .into_iter()
        .flat_map(|roster| roster.members)
        .filter_map(|member| member.assignment)
        .filter(|assignment| {
            assignment_belongs_to(root, assignment)
                && assignment.session_id.as_deref() != Some(session_id)
                && assignment
                    .succeeded_sessions
                    .iter()
                    .any(|id| id == session_id)
        })
        // While the next restore is prepared no Session is bound yet, and the
        // seat still belongs to the conversation it restores (Issue #8985).
        .find_map(|assignment| assignment.seat_session().map(str::to_string)))
}

/// Sessions whose assignment waits for a restore, from the saved record alone.
/// The project owner proves each of them again before it opens anything.
pub fn assigned_restore_sessions(root: &Path) -> HashSet<String> {
    crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(root))
        .ok()
        .and_then(|prefs| prefs.agent_roster)
        .into_iter()
        .flat_map(|roster| roster.members)
        .filter_map(|member| member.assignment)
        .filter(|assignment| {
            assignment_belongs_to(root, assignment) && assignment.is_left_for_restore()
        })
        .filter_map(|assignment| assignment.seat_session().map(str::to_string))
        .collect()
}

/// Whether `session_id` may be restored next to the other seats of its
/// worktree: it holds an assignment, and nothing runs or opens under it.
pub(crate) fn session_holds_waiting_seat(
    root: &Path,
    sessions_dir: &Path,
    session_id: &str,
) -> bool {
    crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(root))
        .ok()
        .and_then(|prefs| prefs.agent_roster)
        .into_iter()
        .flat_map(|roster| roster.members)
        .filter_map(|member| member.assignment)
        .any(|assignment| {
            assignment_belongs_to(root, &assignment)
                && assignment.is_left_for_restore()
                && assignment.seat_session() == Some(session_id)
                && !assignment_is_busy(root, &assignment, sessions_dir)
        })
}

/// Whether a live host already runs `session_id` under its assignment.
pub(crate) fn session_holds_open_seat(root: &Path, session_id: &str) -> bool {
    crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(root))
        .ok()
        .and_then(|prefs| prefs.agent_roster)
        .into_iter()
        .flat_map(|roster| roster.members)
        .filter_map(|member| member.assignment)
        .any(|assignment| {
            assignment_belongs_to(root, &assignment)
                && assignment.session_id.as_deref() == Some(session_id)
                && !assignment.is_left_for_restore()
        })
}

/// Rewrite the seats `matches` selects; `None` from `update` frees the member.
fn update_seats(
    root: &Path,
    matches: impl Fn(&AgentMemberAssignment) -> bool,
    update: impl Fn(AgentMemberAssignment) -> Option<AgentMemberAssignment>,
) -> Result<bool, String> {
    let path = crate::scheduler_prefs_path_for_repo_path(root);
    let selected = |prefs: &crate::SchedulerPrefs| {
        prefs
            .agent_roster
            .iter()
            .flat_map(|roster| &roster.members)
            .filter_map(|member| member.assignment.as_ref())
            .any(|assignment| {
                assignment.role == AgentAssignmentRole::Implementation
                    && assignment_belongs_to(root, assignment)
                    && matches(assignment)
            })
    };
    if !selected(&crate::load_scheduler_prefs(&path).map_err(|error| error.to_string())?) {
        return Ok(false);
    }
    crate::try_mutate_scheduler_prefs(&path, |prefs| {
        let Some(roster) = prefs.agent_roster.as_mut() else {
            return Ok(false);
        };
        let mut freed = Vec::new();
        let mut changed = false;
        for member in &mut roster.members {
            let Some(assignment) = member.assignment.take_if(|assignment| {
                assignment.role == AgentAssignmentRole::Implementation
                    && assignment_belongs_to(root, assignment)
                    && matches(assignment)
            }) else {
                continue;
            };
            changed = true;
            member.assignment = update(assignment.clone());
            if member.assignment.is_none() {
                freed.push(assignment);
            }
        }
        if changed {
            roster.revision = roster
                .revision
                .checked_add(1)
                .ok_or_else(|| io::Error::other("Agent roster revision exhausted"))?;
        }
        for assignment in freed {
            prefs.fail_released_launch_reservation(&assignment);
        }
        Ok(changed)
    })
    .map(|(_, changed)| changed)
    .map_err(|error| error.to_string())
}

/// Keep the seat of a Session its own host just ended for the next start.
/// `false` when its window is not kept, so the member is free as before.
pub(crate) fn keep_seat_for_restore(
    root: &Path,
    sessions_dir: &Path,
    session_id: &str,
    reservation_id: &str,
) -> Result<bool, String> {
    let wait = |mut assignment: AgentMemberAssignment| {
        assignment.restore = Some(SeatRestore {
            session_id: session_id.to_string(),
            state: SeatRestoreState::Waiting,
        });
        assignment
    };
    let pinned = crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(root))
        .map_err(|error| error.to_string())?
        .agent_switch_intents
        .values()
        .any(|intent| {
            intent.has_admission_pin() && intent.source.assignment.reservation_id == reservation_id
        });
    if pinned {
        return Ok(false);
    }
    update_seats(
        root,
        |assignment| {
            assignment.reservation_id == reservation_id
                && assignment.session_id.as_deref() == Some(session_id)
                && assignment.host_pid == std::process::id()
                && assignment_awaits_restore(&wait(assignment.clone()), sessions_dir)
        },
        |assignment| Some(wait(assignment)),
    )
}

/// This process now runs the agent of `session_id`, whose former host is gone
/// (Issue #9051). The member keeps its assignment as if nothing happened, also
/// when a reader already noted a wait for its restore.
#[cfg(unix)]
pub(crate) fn take_over_seat(root: &Path, session_id: &str) -> Result<bool, String> {
    let started = crate::process::host_process_start_time(std::process::id());
    let host = crate::process::current_hostname();
    update_seats(
        root,
        |assignment| {
            assignment.seat_session() == Some(session_id) && assignment.is_left_for_restore()
        },
        |mut assignment| {
            assignment.session_id = Some(session_id.to_string());
            assignment.restore = None;
            assignment.host_id.clone_from(&host);
            assignment.host_pid = std::process::id();
            assignment.host_started_at = started;
            Some(assignment)
        },
    )
}

/// Return the seat of a restore that ended before its window was installed.
pub(crate) fn return_unopened_seat(root: &Path, reservation_id: &str) -> Result<bool, String> {
    update_seats(
        root,
        |assignment| {
            assignment.reservation_id == reservation_id
                && assignment.host_pid == std::process::id()
                && assignment
                    .restore
                    .as_ref()
                    .is_some_and(|seat| seat.state == SeatRestoreState::Opening)
        },
        |mut assignment| {
            assignment.return_to_wait();
            Some(assignment)
        },
    )
}

/// Settle the seat of a Session whose restore was refused. A refusal keeps the
/// member (`finished == false`); finished work has no assignment to keep.
pub(crate) fn settle_refused_seat(
    root: &Path,
    sessions_dir: &Path,
    session_id: &str,
    finished: bool,
) -> Result<bool, String> {
    update_seats(
        root,
        |assignment| {
            assignment.session_id.as_deref() == Some(session_id)
                && assignment.is_left_for_restore()
                && !assignment_is_busy(root, assignment, sessions_dir)
        },
        |mut assignment| {
            assignment.restore = Some(SeatRestore {
                session_id: session_id.to_string(),
                state: SeatRestoreState::Refused,
            });
            (!finished).then_some(assignment)
        },
    )
}

/// The PM gives up a seat that waits for its restore.
pub fn release_waiting_seat(
    root: &Path,
    sessions_dir: &Path,
    reservation_id: &str,
) -> Result<(), String> {
    // Reading notes every wait, so the record below decides by itself.
    read_project_roster(root, sessions_dir)?;
    if update_seats(
        root,
        |assignment| assignment.reservation_id == reservation_id && assignment.is_waiting_seat(),
        |_| None,
    )? {
        Ok(())
    } else {
        Err(format!(
            "Reservation {reservation_id} does not wait for a restore; end a running member with pane.close"
        ))
    }
}

/// Migrate only a proven current Session, never a historical name-only row.
pub fn adopt_project_member_session(
    root: &Path,
    sessions_dir: &Path,
    session: &mut gwt_agent::Session,
) -> Result<Option<String>, String> {
    let expected_project = gwt_core::paths::project_scope_hash(root);
    if session.repo_hash.as_deref() != Some(expected_project.as_str())
        && crate::scheduler_prefs_path_for_repo_path(
            session
                .project_state_root
                .as_deref()
                .unwrap_or(&session.worktree_path),
        ) != crate::scheduler_prefs_path_for_repo_path(root)
    {
        return Err(format!(
            "Agent Session belongs to another project: expected {expected_project}, recorded {:?}; restore from its own project",
            session.repo_hash
        ));
    }
    if session.agent_member_id.is_some() || registered_session_member_id(session)?.is_some() {
        let roster = read_project_roster(root, sessions_dir)?;
        let Some(resolved) = registered_session_member_id(session)? else {
            // The conversation goes on under the next free place.
            return Ok(None);
        };
        let member = roster
            .members
            .iter()
            .find(|member| member.agent_member_id == resolved)
            .ok_or("Registered Agent is missing")?;
        if member.agent_id.as_deref() != Some(session.agent_id.command())
            && (!session_belongs_to_project(root, session)
                || !gwt_agent::Session::load(&sessions_dir.join(format!("{}.toml", session.id)))
                    .is_ok_and(|saved| {
                        serde_json::to_value(saved).ok() == serde_json::to_value(&*session).ok()
                    }))
        {
            return Err("Exact restored Agent has no matching persisted Session identity".into());
        }
        return Ok(Some(resolved));
    }
    let Some(name) = session
        .agent_name
        .as_ref()
        .filter(|name| !name.trim().is_empty())
    else {
        return Ok(None);
    };
    let inventory = crate::session_inventory::observe_session(session, sessions_dir);
    let persisted = gwt_agent::Session::load(&sessions_dir.join(format!("{}.toml", session.id)))
        .is_ok_and(|saved| {
            serde_json::to_value(saved).ok() == serde_json::to_value(&*session).ok()
        });
    if inventory.sessions.is_empty() && !persisted {
        return Ok(None);
    }
    let path = crate::scheduler_prefs_path_for_repo_path(root);
    let candidate = AgentMember {
        pm_eligible: false,
        pm_project_key: None,
        agent_member_id: uuid::Uuid::new_v4().to_string(),
        agent_id: Some(session.agent_id.command().to_string()),
        name: name.clone(),
        created_at: session.created_at.to_rfc3339(),
        origin_session_id: Some(session.id.clone()),
        last_issue_number: session.linked_issue_number,
        last_spec_number: session.linked_issue_number.and_then(|number| {
            crate::scheduler_worker::cached_agent_member_spec_owner(root, number)
        }),
        last_owner_project_key: Some(gwt_core::paths::project_scope_hash(root).to_string()),
        assignment: inventory
            .sessions
            .first()
            .map(|observed| AgentMemberAssignment {
                role: Default::default(),
                pm_profile_revision: None,
                project_key: Some(gwt_core::paths::project_scope_hash(root).to_string()),
                reservation_id: session.id.clone(),
                session_id: Some(session.id.clone()),
                issue_number: session.linked_issue_number,
                spec_number: None,
                delivery_id: None,
                host_id: crate::process::current_hostname(),
                host_pid: observed.host_pid,
                host_started_at: crate::process::host_process_start_time(observed.host_pid),
                scope: None,
                restore: None,
                succeeded_sessions: Vec::new(),
            }),
        traits: Default::default(),
        avatar: Default::default(),
        only_projects: Default::default(),
        left_out: false,
        place: false,
    };
    let mut seed = initial_project_members(root, &path, sessions_dir)?;
    if !seed
        .iter()
        .any(|member| member.origin_session_id == candidate.origin_session_id)
    {
        // The exact Session being restored is also a current member candidate,
        // even when its previous process has already stopped.
        seed.push(candidate.clone());
    }
    let (_, member_id) = crate::try_mutate_scheduler_prefs(&path, |prefs| {
        ensure_roster(root, prefs, &path, &seed, sessions_dir, None)
            .map_err(std::io::Error::other)?;
        let roster = prefs.agent_roster.as_mut().expect("initialized roster");
        if let Some(member) = roster.members.iter().find(|member| {
            member.origin_session_id.as_deref() == Some(session.id.as_str())
                && member.created_at == candidate.created_at
        }) {
            return Ok(member.agent_member_id.clone());
        }
        if roster
            .members
            .iter()
            .any(|member| member.name.eq_ignore_ascii_case(name))
        {
            return Err(std::io::Error::other(
                "Legacy Agent name is ambiguous; member identity cannot be inferred",
            ));
        }
        let member_id = candidate.agent_member_id.clone();
        roster.members.push(candidate);
        remember(
            &history_for_prefs(&path).map_err(std::io::Error::other)?,
            &HashSet::from([name.clone()]),
        )
        .map_err(std::io::Error::other)?;
        roster.revision = roster
            .revision
            .checked_add(1)
            .ok_or_else(|| std::io::Error::other("Agent roster revision exhausted"))?;
        Ok(member_id)
    })
    .map_err(|error| error.to_string())?;
    let previous = session.clone();
    session.agent_member_id = Some(member_id.clone());
    if !session
        .save_if_unchanged(sessions_dir, &previous)
        .map_err(|error| error.to_string())?
    {
        return Err("Session changed during Agent member migration".into());
    }
    Ok(Some(member_id))
}

/// Whether the Session just bound to `new` replaces the seats of its Issue that
/// wait for a restore (Issue #8986). A restored seat continues its own work, a
/// reviewer implements nothing, and an additional launch joins a running seat.
/// The queue marks the latter; a launch by hand has only the seats to go by.
fn takes_over_waiting_seats(
    root: &Path,
    prefs: &crate::SchedulerPrefs,
    new: &AgentMemberAssignment,
    resumed: bool,
    is_idle: impl Fn(&AgentMemberAssignment) -> bool,
) -> bool {
    if new.role != AgentAssignmentRole::Implementation
        || new.issue_number.is_none()
        || new.restore.is_some()
    {
        return false;
    }
    match new.delivery_id.as_deref() {
        Some(delivery) => !prefs.is_alongside_reservation(delivery),
        None => {
            !resumed
                && !cohabiting_seats(root, prefs, new)
                    .any(|seat| seat.session_id.is_some() && !is_idle(seat))
        }
    }
}

/// The other implementation assignments of the Issue `new` works on.
fn cohabiting_seats<'a>(
    root: &'a Path,
    prefs: &'a crate::SchedulerPrefs,
    new: &'a AgentMemberAssignment,
) -> impl Iterator<Item = &'a AgentMemberAssignment> {
    prefs
        .agent_roster
        .iter()
        .flat_map(|roster| &roster.members)
        .filter_map(|member| member.assignment.as_ref())
        .filter(move |seat| {
            seat.role == AgentAssignmentRole::Implementation
                && seat.issue_number == new.issue_number
                && assignment_belongs_to(root, seat)
                && seat.reservation_id != new.reservation_id
        })
}

fn update_member_assignment(
    root: &Path,
    sessions_dir: &Path,
    member_id: &str,
    reservation_id: &str,
    restored_from: Option<&str>,
    resumed: bool,
    update: impl FnOnce(&mut AgentMemberAssignment),
) -> Result<(), String> {
    let path = crate::scheduler_prefs_path_for_repo_path(root);
    let member_id = crate::agent_registry::resolve_member_id(root, member_id)
        .map_err(|error| error.to_string())?;
    // Processes are observed before the writer lock, and only for an Issue that
    // has a seat to give up.
    let prefs = crate::load_scheduler_prefs(&path).map_err(|error| error.to_string())?;
    let observed = prefs
        .agent_roster
        .iter()
        .flat_map(|roster| &roster.members)
        .filter_map(|member| member.assignment.as_ref())
        .find(|assignment| assignment.reservation_id == reservation_id)
        .is_some_and(|new| {
            cohabiting_seats(root, &prefs, new).any(AgentMemberAssignment::is_left_for_restore)
        })
        .then(|| dead_project_assignments(root, &path, sessions_dir))
        .transpose()?;
    crate::try_mutate_scheduler_prefs(&path, |prefs| {
        let (dead, waiting) = observed
            .as_ref()
            .map(|observed| settle_dead_assignments(prefs, observed))
            .unwrap_or_default();
        let roster = prefs
            .agent_roster
            .as_mut()
            .ok_or_else(|| std::io::Error::other("Agent roster is missing"))?;
        let assignment = roster
            .members
            .iter_mut()
            .find(|member| member.agent_member_id == member_id)
            .and_then(|member| member.assignment.as_mut())
            .filter(|assignment| assignment.reservation_id == reservation_id)
            .ok_or_else(|| std::io::Error::other("Agent member reservation changed"))?;
        if !assignment_belongs_to(root, assignment) {
            return Err(std::io::Error::other(format!(
                "Agent reservation belongs to project {:?}, current project {}; bind from its owning project",
                assignment.project_key, gwt_core::paths::project_scope_hash(root)
            )));
        }
        update(assignment);
        let mut assignment = assignment.clone();
        roster.revision = roster
            .revision
            .checked_add(1)
            .ok_or_else(|| std::io::Error::other("Agent roster revision exhausted"))?;
        prefs.bind_launch_reservation(&member_id, &assignment, restored_from);
        // A reader may have noted the wait since the observation; a restore
        // that started since then has a live host and is left alone.
        let waits = |seat: &AgentMemberAssignment| {
            seat.is_left_for_restore() && waiting.iter().any(|seen| seen.is_same_reservation(seat))
        };
        if !takes_over_waiting_seats(root, prefs, &assignment, resumed, |seat| {
            waits(seat) || dead.contains(seat)
        }) {
            return Ok(());
        }
        let given_up: Vec<_> = cohabiting_seats(root, prefs, &assignment)
            .filter(|seat| waits(seat))
            .cloned()
            .collect();
        for seat in &given_up {
            assignment
                .succeeded_sessions
                .extend(seat.succeeded_sessions.iter().cloned());
            assignment
                .succeeded_sessions
                .extend(seat.seat_session().map(str::to_string));
            prefs.end_overtaken_launch_reservation(seat);
        }
        for member in &mut prefs.agent_roster.as_mut().expect("bound roster").members {
            if member.agent_member_id == member_id {
                member.assignment = Some(assignment.clone());
            } else if member
                .assignment
                .as_ref()
                .is_some_and(|seat| given_up.contains(seat))
            {
                member.assignment = None;
            }
        }
        Ok(())
    })
    .map_err(|error| error.to_string())?;
    Ok(())
}

pub fn release_project_member(
    root: &Path,
    sessions_dir: &Path,
    member_id: &str,
    reservation_id: &str,
) -> Result<(), String> {
    if crate::agent_registry::pm_assignment(root, member_id, reservation_id)
        .map_err(|error| error.to_string())?
        .is_some()
    {
        return Err(
            "PM reservations require exact pre-child cancellation or physical owner reap".into(),
        );
    }
    let path = crate::scheduler_prefs_path_for_repo_path(root);
    let member_id = crate::agent_registry::resolve_member_id(root, member_id)
        .map_err(|error| error.to_string())?;
    let observed = crate::load_scheduler_prefs(&path)
        .map_err(|error| error.to_string())?
        .agent_roster
        .and_then(|roster| {
            roster
                .members
                .into_iter()
                .find(|member| member.agent_member_id == member_id)
                .and_then(|member| member.assignment)
        })
        .filter(|assignment| assignment.reservation_id == reservation_id);
    let Some(observed) = observed else {
        return Ok(());
    };
    if !assignment_belongs_to(root, &observed) {
        return Err(format!(
            "Agent reservation belongs to project {:?}, current project {}; release from its owning project",
            observed.project_key, gwt_core::paths::project_scope_hash(root)
        ));
    }
    if observed.is_waiting_seat() {
        // The failed restore already returned the seat to its conversation.
        return Ok(());
    }
    if (!observed.host_id.is_empty() && observed.host_id != crate::process::current_hostname())
        || observed.host_pid != std::process::id()
    {
        return Err("Only the exact reserving host may release an Agent member".into());
    }
    if let Some(session_id) = observed.session_id.as_deref() {
        let sessions = sessions_dir;
        let session = gwt_agent::Session::load(&sessions.join(format!("{session_id}.toml")))
            .map_err(|error| format!("Cannot release an unobserved Agent Session: {error}"))?;
        let inventory = crate::session_inventory::observe_session(&session, sessions);
        if !inventory.sessions.is_empty() || !inventory.uncertainties.is_empty() {
            return Err("Agent member retains a live or uncertain Session".into());
        }
    }
    if observed.restore.is_some() {
        return return_unopened_seat(root, reservation_id).map(|_| ());
    }
    crate::try_mutate_scheduler_prefs(&path, |prefs| {
        if prefs.agent_switch_intents.values().any(|intent| {
            intent.request.disposition == crate::scheduler::AgentSwitchDisposition::SaveAndReturn
                && intent.has_admission_pin()
                && intent.source.assignment.is_same_reservation(&observed)
        }) {
            return Err(std::io::Error::other(
                "Saved Work return is waiting for an exact reaped-member release",
            ));
        }
        if let Some(roster) = prefs.agent_roster.as_mut() {
            if let Some(member) = roster.members.iter_mut().find(|member| {
                member.agent_member_id == member_id
                    && member
                        .assignment
                        .as_ref()
                        .is_some_and(|current| current.is_same_reservation(&observed))
            }) {
                member.assignment = None;
                roster.revision = roster
                    .revision
                    .checked_add(1)
                    .ok_or_else(|| std::io::Error::other("Agent roster revision exhausted"))?;
                prefs.fail_released_launch_reservation(&observed);
            }
        }
        Ok(())
    })
    .map_err(|error| error.to_string())?;
    Ok(())
}

/// What still speaks for a running agent, so that a refusal can be acted on.
fn retained_evidence(observed: &crate::session_inventory::SessionInventory) -> String {
    let running = observed
        .sessions
        .iter()
        .map(|session| format!("; still running: {session:?}"));
    let unread = observed.uncertainties.iter().map(|uncertainty| {
        format!(
            "; {}: {}",
            uncertainty.reason,
            uncertainty.runtime_path.display()
        )
    });
    running.chain(unread).collect()
}

/// The physical owner may release only its exact reaped reservation while
/// holding the captured Session path lease, including an already removed Session.
pub(crate) fn release_reaped_project_member(
    root: &Path,
    sessions_dir: &Path,
    captured: &gwt_agent::Session,
    reservation_id: &str,
    pty: &gwt_terminal::PtyHandle,
) -> Result<(), String> {
    use crate::scheduler::{AgentSwitchDisposition, AgentSwitchStage};

    if crate::pm_registry::is_canonical_pm_worktree(&captured.worktree_path) {
        return release_reaped_pm_member(root, sessions_dir, captured, Some(reservation_id), pty);
    }
    let Some(member_id) = captured.agent_member_id.as_deref() else {
        return Ok(());
    };
    if !pty.tree_exit_confirmed() || pty.process_id().is_none_or(|pid| pid == 0) {
        return Err("Agent reservation has no exact reaped project process".into());
    }
    // The real owner captured the Session before Git metadata could disappear.
    // Do not redirect its close into a new path-derived project store.
    let mut captured_assignment = None;
    let project_key = match captured.repo_hash.as_deref() {
        Some(key) => {
            gwt_core::repo_hash::ProjectKey::parse(key).map_err(|error| error.to_string())?
        }
        None if root.exists() => gwt_core::paths::project_scope_hash(root),
        None => {
            let snapshot = crate::agent_registry::SessionMemberSnapshot::load()
                .map_err(|error| error.to_string())?;
            let mut assignments = snapshot
                .assignments_for_member(member_id)
                .map_err(|error| error.to_string())?
                .into_iter()
                .filter(|assignment| {
                    assignment.role != AgentAssignmentRole::Pm
                        && assignment.reservation_id == reservation_id
                        && assignment.session_id.as_deref() == Some(captured.id.as_str())
                        && assignment.host_id == crate::process::current_hostname()
                        && assignment.host_pid == std::process::id()
                        && assignment.host_started_at.is_some_and(|started| {
                            started > 0
                                && Some(started)
                                    == crate::process::host_process_start_time(std::process::id())
                        })
                });
            let assignment = assignments.next().ok_or_else(|| {
                "Cannot prove the reaped Agent reservation; retry cleanup".to_string()
            })?;
            if assignments.next().is_some() {
                return Err("Reaped Agent reservation is ambiguous; retry cleanup".into());
            }
            let key = assignment.project_key.as_deref().ok_or_else(|| {
                "Reaped Agent reservation has no stored project; retry cleanup".to_string()
            })?;
            let project_key =
                gwt_core::repo_hash::ProjectKey::parse(key).map_err(|error| error.to_string())?;
            captured_assignment = Some(assignment);
            project_key
        }
    };
    if root.exists() && project_key != gwt_core::paths::project_scope_hash(root) {
        return Err("Agent reservation belongs to another project".into());
    }
    let prefs_path =
        gwt_core::paths::gwt_project_dir(&project_key).join("project-state/issue-monitor.json");
    let member_id = crate::agent_registry::resolve_member_id_in_source(&project_key, member_id)
        .map_err(|error| error.to_string())?;
    gwt_agent::with_session_path_lease(sessions_dir, &captured.id, |state| {
        let terminal_session = match state {
            gwt_agent::SessionPathState::Missing => {
                if !missing_session_is_absent(sessions_dir, &captured.id)? {
                    return Err(std::io::Error::other(
                        "Agent reservation retains unconfirmed runtime evidence",
                    ));
                }
                false
            }
            gwt_agent::SessionPathState::Present(current)
                if current.created_at == captured.created_at
                    && current.agent_member_id == captured.agent_member_id
                    && current.execution_binding == captured.execution_binding
                    && current.worktree_path == captured.worktree_path
                    && current.agent_id == captured.agent_id =>
            {
                let observed = crate::session_inventory::observe_session(&current, sessions_dir);
                if !observed.sessions.is_empty() || !observed.uncertainties.is_empty() {
                    return Err(std::io::Error::other(format!(
                        "Agent reservation retains live or uncertain runtime evidence{}",
                        retained_evidence(&observed)
                    )));
                }
                matches!(
                    current.status,
                    gwt_agent::AgentStatus::Stopped | gwt_agent::AgentStatus::Interrupted
                ) && !current.restore_window_on_startup
            }
            gwt_agent::SessionPathState::Present(_) if captured_assignment.is_some() => {
                return Err(std::io::Error::other(
                    "Reaped Agent Session changed; retry cleanup",
                ));
            }
            gwt_agent::SessionPathState::Present(_) => return Ok(()),
            gwt_agent::SessionPathState::Error(error) => return Err(error),
        };
        crate::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
            let Some(roster) = prefs.agent_roster.as_mut() else {
                if captured_assignment.is_some() {
                    return Err(std::io::Error::other(
                        "Reaped Agent roster unavailable; retry cleanup",
                    ));
                }
                return Ok(());
            };
            let Some(member) = roster.members.iter_mut().find(|member| {
                member.agent_member_id == member_id
                    && captured_assignment
                        .as_ref()
                        .is_none_or(|expected| {
                            member
                                .assignment
                                .as_ref()
                                .is_some_and(|current| current.is_same_reservation(expected))
                        })
                    && member.assignment.as_ref().is_some_and(|assignment| {
                        assignment
                            .project_key
                            .as_deref()
                            .is_none_or(|key| key == project_key.as_str())
                            && assignment.reservation_id == reservation_id
                            && assignment.session_id.as_deref() == Some(captured.id.as_str())
                            && assignment.host_id == crate::process::current_hostname()
                            && assignment.host_pid == std::process::id()
                            && assignment.host_started_at.is_some_and(|started| {
                                started > 0
                                    && Some(started)
                                        == crate::process::host_process_start_time(
                                            std::process::id(),
                                        )
                            })
                    })
            }) else {
                if captured_assignment.is_some() {
                    return Err(std::io::Error::other(
                        "Reaped Agent reservation changed; retry cleanup",
                    ));
                }
                return Ok(());
            };
            if let Some(intent) = prefs.agent_switch_intents.values().find(|intent| {
                intent.has_admission_pin()
                    && (!intent.runtime_exit_confirmed
                        || (intent.request.disposition == AgentSwitchDisposition::SaveAndReturn
                            && !intent.accepts_runtime_exit_receipt()))
                    && member.assignment.as_ref().is_some_and(|current| {
                            current.is_same_reservation(&intent.source.assignment)
                        })
            }) {
                if captured_assignment.is_some()
                    || intent.request.disposition == AgentSwitchDisposition::SaveAndReturn
                {
                    return Err(std::io::Error::other(
                        "Reaped Agent reservation is pinned; retry cleanup",
                    ));
                }
                return Ok(());
            }
            let returned_operation = prefs
                .agent_switch_intents
                .values()
                .find(|intent| {
                    intent.request.disposition == AgentSwitchDisposition::SaveAndReturn
                        && intent.stage == AgentSwitchStage::StoppingCurrent
                        && intent.request.member_id == member_id
                        && member.assignment.as_ref().is_some_and(|current| {
                            current.is_same_reservation(&intent.source.assignment)
                        })
                })
                .map(|intent| {
                    if !terminal_session
                        || !intent.runtime_stop.as_ref().is_some_and(|proof| {
                            pty.process_id() == Some(proof.child_pid)
                                && gwt_agent::SessionExecutionIdentity::from_session(captured)
                                    .is_ok_and(|identity| {
                                        identity.as_ref() == Some(&proof.execution_identity)
                                    })
                        })
                    {
                        return Err(std::io::Error::other(
                            "Saved Work return requires the captured reaped runtime and terminal Session",
                        ));
                    }
                    let stage = if intent.stop.is_some() {
                        AgentSwitchStage::Completed
                    } else {
                        AgentSwitchStage::Returned
                    };
                    Ok((intent.request.operation_id.clone(), stage))
                })
                .transpose()?;
            member.assignment = None;
            roster.revision = roster
                .revision
                .checked_add(1)
                .ok_or_else(|| std::io::Error::other("Agent roster revision exhausted"))?;
            if let Some((operation, stage)) = returned_operation {
                prefs
                    .transition_agent_switch(&operation, stage, None)
                    .map_err(std::io::Error::other)?;
            }
            Ok(())
        })?;
        Ok(())
    })
    .map_err(|error| error.to_string())
}

/// Physical PM completion, including a legacy owner with no member metadata.
pub(crate) fn release_reaped_pm_member(
    root: &Path,
    sessions_dir: &Path,
    captured: &gwt_agent::Session,
    reservation: Option<&str>,
    pty: &gwt_terminal::PtyHandle,
) -> Result<(), String> {
    let Some((key, member, expected)) =
        crate::agent_registry::reaped_pm_assignment(root, captured, reservation)
            .map_err(|error| error.to_string())?
    else {
        return Ok(());
    };
    if !pty.tree_exit_confirmed() || pty.process_id().is_none_or(|pid| pid == 0) {
        return Err("PM reservation has no exact reaped project process".into());
    }
    gwt_agent::with_session_path_lease(sessions_dir, &captured.id, |state| {
        match state {
            gwt_agent::SessionPathState::Missing => {
                if !missing_session_is_absent(sessions_dir, &captured.id)? {
                    return Err(std::io::Error::other(
                        "PM reservation retains unconfirmed runtime evidence",
                    ));
                }
            }
            gwt_agent::SessionPathState::Present(current)
                if current.id == captured.id
                    && current.created_at == captured.created_at
                    && current.agent_member_id == captured.agent_member_id
                    && current.agent_id == captured.agent_id
                    && current.execution_binding == captured.execution_binding
                    && current.worktree_path == captured.worktree_path =>
            {
                let observation = crate::session_inventory::observe_session(&current, sessions_dir);
                if !observation.sessions.is_empty() || !observation.uncertainties.is_empty() {
                    return Err(std::io::Error::other(format!(
                        "PM reservation retains live or uncertain runtime evidence{}",
                        retained_evidence(&observation)
                    )));
                }
            }
            gwt_agent::SessionPathState::Present(_) => {
                return Err(std::io::Error::other(
                    "PM Session identity changed before owner reap",
                ))
            }
            gwt_agent::SessionPathState::Error(error) => return Err(error),
        }
        crate::agent_registry::release_reaped_pm_assignment(&key, &member, &expected, captured)
    })
    .map_err(|error| error.to_string())
}

// Keep the catalog in the same language as the visible identity. Each catalog
// contains over 200 real given names, spread across initials, sounds and lengths.
const EN_NAMES: &str = "
Ada Alice Amelia Anna Audrey Arthur Asher Austin
Beatrice Bella Beth Blake Bonnie Brandon Brian Brooke
Caleb Camilla Cara Casey Charles Chloe Clara Cole
Daisy Daniel Daphne David Dean Delia Diana Dylan
Eden Edgar Edith Eleanor Elena Eli Emma Ethan
Faith Faye Felix Finn Fiona Flora Frances Frank
Gabriel Gail Gemma George Gideon Grace Grant Gwen
Hannah Harriet Harvey Hazel Hector Henry Holly Hugo
Ian Ida Imogen India Ingrid Irene Iris Isaac
Jack Jacob Jade James Jane Jasper Jonah Julia
Kate Keira Kelly Kelsey Kenneth Kevin Kira Kyle
Lara Laura Leo Liam Lily Logan Louis Lucy
Mabel Maeve Marcus Maria Maya Miles Molly Morgan
Nadia Naomi Nathan Nell Nicholas Nina Noah Nora
Olive Oliver Olivia Omar Opal Orla Oscar Owen
Paige Parker Patrick Paul Pearl Penny Peter Phoebe
Quentin Quinn Quincy Quintin Quinlan Quinton Queenie Quiana
Rachel Ralph Rebecca Reid Rhys Riley Rose Ruby
Sadie Sam Sarah Scott Seth Simon Sophie Stella
Tara Taylor Tessa Theo Thomas Tobias Toby Tristan
Una Ulysses Ulric Upton Ursula Uri Uriah Unity
Valerie Vanessa Vera Vernon Victor Victoria Vince Violet
Wade Walter Warren Wendy Wesley Whitney William Willow
Xander Xavier Xena Xenia Ximena Xiomara Xavion Xyla
Yale Yasmin Yara Yvette Yolanda York Yusuf Yvonne
Zachary Zara Zane Zelda Zena Zia Zoe Zora
";
const JA_NAMES: &str = "
アイ アオイ アカネ アキ アキラ アサヒ アスカ アズサ アツシ アヤ アユミ アラタ アリサ
イオリ イクミ イズミ イチカ イッセイ イツキ イブキ イヨ イロハ
ウタ ウミ ウララ ウキョウ ウメ ウノ
エイジ エイタ エツコ エナ エマ エミ エリ エリカ
オト オトハ オサム オウジ オウカ オウタ オリエ
カイ カエデ カオリ カズキ カズハ カナ カナタ カナメ カホ カリン
キイ キキ キコ キョウ キョウカ キョウヘイ キヨ キヨミ キララ
クミ クミコ クルミ クニオ クニコ クオン クララ
ケイ ケイコ ケイタ ケイゴ ケント ケン ケンジ
コウ コウタ コウキ コウヘイ ココ ココナ コト コトネ コハル コマチ
サエ サキ サクラ サチ サチコ サト サトシ サナ サヤ サラ
シオリ シズカ シノ シノブ シホ シュウ シュン ショウ ショウタ シン シンタロウ
スイ スズ スズカ スズネ スバル スミ スミレ スナオ
セイ セイジ セイナ セイラ セツ セナ セリ セリナ
ソウ ソウタ ソウマ ソノ ソノカ ソラ
タイガ タイチ タクミ タケシ タケル タツキ タツヤ タマキ
チアキ チカ チサ チトセ チナ チハル チヒロ
ツカサ ツキ ツバキ ツバサ ツムギ ツヨシ
テツ テツオ テツヤ テル テルミ テン テンマ
トウカ トウマ トキ トシオ トモ トモキ トモヤ トワ
ナオ ナオキ ナギ ナギサ ナツ ナツキ ナツミ ナナ ナナミ ナル ナルミ
ニイナ ニコ ニナ ニジ ニジカ ニシキ
ネネ ネイロ ネム ノア ノゾミ ノドカ ノノ ノリ ノリコ
ハジメ ハナ ハノン ハヤテ ハヤト ハル ハルカ ハルキ ハルト ハルナ
ヒカリ ヒカル ヒサコ ヒトミ ヒナ ヒナタ ヒビキ ヒマリ ヒロ ヒロキ
フウ フウカ フウタ フク フミ フミカ フミヤ フユ フユカ
ヘイジ ヘイタ ホノカ ホタル ホシ ホクト ホナミ ホマレ
マイ マオ マキ マコ マコト マサキ マサト マナ マナミ マホ マユ マリ
ミオ ミカ ミキ ミク ミサ ミズキ ミツキ ミドリ ミナ ミノリ ミホ ミヤビ
ムギ ムツキ ムツミ ムネオ メイ メグ メグミ メイカ
モエ モトキ モナ モミジ モモ モモカ モリオ
ヤエ ヤス ヤスコ ヤスヒロ ヤマト ヤヨイ
ユイ ユウ ユウカ ユウキ ユウタ ユウナ ユキ ユズ ユズキ ユナ ユメ ユリ
ヨウ ヨウコ ヨシ ヨシキ ヨシノ ヨリ ヨリコ
ライ ライト ライム ラン ランカ ララ
リオ リク リサ リツ リト リナ リホ リョウ リン リンカ
ルイ ルカ ルナ ルリ ルミ ルミコ
レイ レイカ レイコ レオ レナ レン レンカ
ロイ ロカ ロミ ロミナ ロン ワカ ワカナ ワコ ワタル
";

// Expand exhausted given-name catalogs into localized full names rather than
// recycling a historical name with a number. Additional family components can
// expand the catalog again if an entire composed catalog has also been used.
const EN_FAMILY_NAMES: &str = "
Adams Bell Clark Davis Evans Ford Green Hall Irving Jones King Lane Moore
Nash Owen Price Quinn Reed Stone Turner Underwood Vale Walker Xu Young Zane
";
const JA_FAMILY_NAMES: &str = "
アサノ イノウエ ウエダ エンドウ オガワ カトウ キムラ クドウ コバヤシ
サイトウ シミズ スズキ セキ ソノダ タカハシ チバ ツジ テラダ トミタ
ナカムラ ニシダ ノダ ハヤシ ヒラノ フクダ ホンダ マツダ ミウラ
ムラタ モリ ヤマダ ユアサ ヨシダ ワタナベ
";

fn initial(name: &str) -> Option<char> {
    name.chars().next().map(|ch| ch.to_ascii_lowercase())
}

pub fn ensure_available_initial(name: &str, active: &HashSet<String>) -> Result<(), String> {
    if active.iter().any(|other| initial(other) == initial(name)) {
        return Err(format!(
            "Agent name {name}'s initial is occupied; close the conflicting Agent window and retry"
        ));
    }
    Ok(())
}

fn choose(
    language: &str,
    used: &HashSet<String>,
    active: &HashSet<String>,
) -> Result<String, String> {
    let catalog = if language == "ja" { JA_NAMES } else { EN_NAMES };
    let mut candidates: Vec<String> = catalog
        .split_whitespace()
        .filter(|name| !active.iter().any(|other| initial(other) == initial(name)))
        .map(str::to_string)
        .collect();
    if candidates.is_empty() {
        return Err(
            "All Agent name initials are occupied; close an inactive Agent window and retry".into(),
        );
    }
    let (families, separator) = if language == "ja" {
        (JA_FAMILY_NAMES, "・")
    } else {
        (EN_FAMILY_NAMES, " ")
    };
    loop {
        let fresh: Vec<_> = candidates
            .iter()
            .filter(|name| !used.contains(&name.to_lowercase()))
            .collect();
        if !fresh.is_empty() {
            // The first UUID field is 32 random bits (no version/variant bits).
            // Rejection sampling avoids modulo bias for catalogs of any size.
            let count = fresh.len() as u32;
            let limit = u32::MAX - u32::MAX % count;
            let index = loop {
                let random = uuid::Uuid::new_v4().as_fields().0;
                if random < limit {
                    break (random % count) as usize;
                }
            };
            return Ok(fresh[index].clone());
        }
        candidates = candidates
            .iter()
            .flat_map(|name| {
                families
                    .split_whitespace()
                    .map(move |family| format!("{name}{separator}{family}"))
            })
            .collect();
    }
}

/// Names to propose for `count` new agents, with different initials. Nothing
/// is reserved: the person may change every one before anything is saved.
pub fn suggest(count: usize) -> Vec<String> {
    let language = gwt_config::Settings::load()
        .map(|settings| settings.ai.effective_language())
        .unwrap_or("en");
    let mut names = HashSet::new();
    let mut proposed = Vec::with_capacity(count);
    while proposed.len() < count {
        let Ok(name) = choose(language, &HashSet::new(), &names) else {
            break;
        };
        names.insert(name.clone());
        proposed.push(name);
    }
    proposed
}

struct HistoryLock(std::fs::File);

impl Drop for HistoryLock {
    fn drop(&mut self) {
        // A fork can retain this open file description until exec. Closing only
        // the parent's descriptor would leave its completed operation locked.
        let _ = FileExt::unlock(&self.0);
    }
}

fn locked_history(path: &Path) -> Result<(HistoryLock, HashSet<String>), String> {
    let parent = path.parent().ok_or("Agent name history has no parent")?;
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)
        .map_err(|error| error.to_string())?;
    file.try_lock_exclusive()
        .map_err(|error| format!("Agent name history is busy: {error}; retry assignment"))?;
    let mut file = HistoryLock(file);
    let mut content = Vec::new();
    file.0
        .read_to_end(&mut content)
        .map_err(|error| error.to_string())?;
    let mut used = HashSet::new();
    let mut unreadable = 0;
    // The file is append-only, so a line that cannot be read never becomes
    // readable again. Its name is lost either way; refusing the whole history
    // for it would leave the project without any new name for good.
    for line in content
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        match serde_json::from_slice::<String>(line) {
            Ok(name) if !name.trim().is_empty() => {
                used.insert(name.to_lowercase());
            }
            _ => unreadable += 1,
        }
    }
    if unreadable > 0 {
        tracing::warn!(
            path = %path.display(),
            unreadable,
            "agent name history has unreadable lines; the other names are kept"
        );
    }
    // A write that was cut short leaves no line end. The next name must not
    // become part of that line.
    if content.last().is_some_and(|byte| *byte != b'\n') {
        file.0.write_all(b"\n").map_err(|error| error.to_string())?;
    }
    Ok((file, used))
}

fn reserve(
    file: &mut std::fs::File,
    used: &mut HashSet<String>,
    name: &str,
) -> Result<bool, String> {
    if !used.insert(name.to_lowercase()) {
        return Ok(false);
    }
    serde_json::to_writer(&mut *file, name).map_err(|error| error.to_string())?;
    file.write_all(b"\n").map_err(|error| error.to_string())?;
    Ok(true)
}

/// Seed pre-upgrade/restored names before a window can disappear.
pub fn remember(history_path: &Path, names: &HashSet<String>) -> Result<(), String> {
    if names.is_empty() {
        return Ok(());
    }
    let (mut file, mut used) = locked_history(history_path)?;
    let mut changed = false;
    for name in names {
        changed |= reserve(&mut file.0, &mut used, name)?;
    }
    if changed {
        file.0.sync_all().map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// Reserve the name durably before publishing it. Busy history fails closed;
/// callers may retry without inventing or reusing a visible identity.
pub fn allocate(
    history_path: &Path,
    language: &str,
    active: &HashSet<String>,
    known: &HashSet<String>,
) -> Result<String, String> {
    let (mut file, mut used) = locked_history(history_path)?;
    for name in known {
        reserve(&mut file.0, &mut used, name)?;
    }
    let name = choose(language, &used, active)?;
    reserve(&mut file.0, &mut used, &name)?;
    file.0.sync_all().map_err(|error| error.to_string())?;
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One line cut short must not leave the project without names for good.
    #[test]
    fn an_unreadable_history_line_costs_only_its_own_name() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("agent-names.jsonl");
        let mut content = b"\"Maple\"\n\xff\xfe\n\"  \"\n\"Oak\"\n\"Ced".to_vec();
        std::fs::write(&path, &content).unwrap();

        remember(&path, &HashSet::from(["Birch".to_string()])).unwrap();

        content.extend_from_slice(b"\n\"Birch\"\n");
        assert_eq!(std::fs::read(&path).unwrap(), content);
        let (_lock, used) = locked_history(&path).unwrap();
        assert_eq!(used, ["maple", "oak", "birch"].map(str::to_string).into());
    }

    #[test]
    fn rename_preserves_member_and_session_facts_and_rejects_invalid_or_stale_drafts() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let original = read_project_roster(&root, &sessions).unwrap();
        let member =
            reserve_project_member(&root, &sessions, "rename", None, None, None, None).unwrap();
        let mut session = gwt_agent::Session::new(&root, "main", gwt_agent::AgentId::Codex);
        session.agent_member_id = Some(member.agent_member_id.clone());
        session.agent_name = Some(member.name.clone());
        session.save(&sessions).unwrap();
        bind_project_member_session(&root, &member.agent_member_id, "rename", &session.id).unwrap();
        let before = read_project_roster(&root, &sessions).unwrap();
        let session_path = sessions.join(format!("{}.toml", session.id));
        let session_bytes = std::fs::read(&session_path).unwrap();
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(&root);
        let prefs_before = crate::load_scheduler_prefs(&prefs_path).unwrap();
        let rename = |name: &str, revision| {
            let action = serde_json::from_value(serde_json::json!({
                "kind": "rename", "member_id": member.agent_member_id, "name": name,
            }))
            .expect("registered members accept rename actions");
            mutate_project_roster(&root, &sessions, action, Some(revision))
        };
        let renamed = rename("  Maple  ", before.revision).unwrap();
        let mut expected = before.clone();
        expected.revision += 1;
        expected
            .members
            .iter_mut()
            .find(|m| m.agent_member_id == member.agent_member_id)
            .unwrap()
            .name = "Maple".into();
        assert_eq!(renamed, expected);
        assert_eq!(read_project_roster(&root, &sessions).unwrap(), renamed);
        assert_eq!(std::fs::read(&session_path).unwrap(), session_bytes);
        let prefs_after = crate::load_scheduler_prefs(&prefs_path).unwrap();
        assert_eq!(
            prefs_after.launch_profile_pool(),
            prefs_before.launch_profile_pool()
        );
        assert_eq!(
            prefs_after.max_active_agents,
            prefs_before.max_active_agents
        );
        assert_eq!(rename(" Maple ", renamed.revision).unwrap(), renamed);
        for (name, revision) in [
            ("", renamed.revision),
            ("  ", renamed.revision),
            ("Cedar", original.revision),
        ] {
            assert!(rename(name, revision).is_err());
            assert_eq!(read_project_roster(&root, &sessions).unwrap(), renamed);
        }
        let added = mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::Add {
                model: None,
                reasoning: None,
                pm_eligible: false,
                agent_id: None,
                name: Some("Cedar".into()),
            },
            Some(renamed.revision),
        )
        .unwrap();
        assert!(rename(" CEDAR ", added.revision).is_err());
        assert_eq!(read_project_roster(&root, &sessions).unwrap(), added);
        assert_eq!(std::fs::read(session_path).unwrap(), session_bytes);
    }

    #[test]
    fn pm_selection_keeps_identity_and_excludes_the_configured_member_from_implementation() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let original = read_project_roster(&root, &sessions).unwrap();
        let action = serde_json::from_value(serde_json::json!({
            "kind": "add", "agent_id": "codex", "name": "PM Maple", "pm_eligible": true,
        }))
        .unwrap();
        let added =
            mutate_project_roster(&root, &sessions, action, Some(original.revision)).unwrap();
        let member = added.members.last().unwrap();
        assert_eq!(serde_json::to_value(member).unwrap()["pm_eligible"], true);
        let action = serde_json::from_value(serde_json::json!({
            "kind": "select_pm", "member_id": member.agent_member_id,
        }))
        .unwrap();
        let selected =
            mutate_project_roster(&root, &sessions, action, Some(added.revision)).unwrap();
        let selected_value = serde_json::to_value(&selected).unwrap();
        assert_eq!(
            selected_value["members"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["pm_project_key"],
            gwt_core::paths::project_scope_hash(&root).to_string()
        );
        assert_eq!(read_project_roster(&root, &sessions).unwrap(), selected);
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(&root);
        let mut prefs = crate::load_scheduler_prefs(&prefs_path).unwrap();
        assert_eq!(
            crate::SchedulerState::with_prefs(Default::default(), prefs.clone())
                .effective_max_active_agents(),
            original.members.len()
        );
        let worktree = crate::pm_registry::pm_worktree_path_for_repo_path(&root);
        std::fs::create_dir_all(&worktree).unwrap();
        let mut pm = gwt_agent::Session::new(&worktree, "gwt/pm", gwt_agent::AgentId::ClaudeCode);
        pm.project_state_root = Some(root.clone());
        pm.repo_hash = Some(gwt_core::paths::project_scope_hash(&root).to_string());
        pm.save(&sessions).unwrap();
        let selected = prefs
            .agent_roster
            .as_mut()
            .unwrap()
            .members
            .last_mut()
            .unwrap();
        selected.assignment = Some(AgentMemberAssignment {
            role: AgentAssignmentRole::Pm,
            pm_profile_revision: Some("captured-pm-profile".into()),
            project_key: Some(gwt_core::paths::project_scope_hash(&root).to_string()),
            reservation_id: "role-guard".into(),
            session_id: Some(pm.id.clone()),
            issue_number: None,
            spec_number: None,
            delivery_id: None,
            host_id: crate::process::current_hostname(),
            host_pid: std::process::id(),
            host_started_at: crate::process::host_process_start_time(std::process::id()),
            scope: None,
            restore: None,
            succeeded_sessions: Vec::new(),
        });
        let before = prefs.clone();
        synchronize_roster_tools(&root, &mut prefs, &prefs_path, &sessions, None).unwrap();
        assert_eq!(
            prefs, before,
            "schema3 PM tool must not rewrite its Codex implementation core"
        );
        resize_shared_roster(&mut prefs, 1).unwrap();
        assert_eq!(
            prefs
                .agent_roster
                .as_ref()
                .unwrap()
                .implementation_enabled_count(),
            1
        );
        assert_eq!(
            prefs.agent_roster.as_ref().unwrap().members.last().unwrap(),
            before
                .agent_roster
                .as_ref()
                .unwrap()
                .members
                .last()
                .unwrap()
        );
        prefs
            .agent_roster
            .as_mut()
            .unwrap()
            .members
            .last_mut()
            .unwrap()
            .assignment
            .as_mut()
            .unwrap()
            .role = AgentAssignmentRole::Implementation;
        assert!(
            synchronize_roster_tools(&root, &mut prefs, &prefs_path, &sessions, None).is_err(),
            "implementation tool mismatch must still be rejected"
        );
    }

    #[test]
    fn explicit_registration_preserves_name_identity_and_rejects_invalid_or_stale_writes() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let original = read_project_roster(&root, &sessions).unwrap();
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(&root);
        let prefs_before = crate::load_scheduler_prefs(&prefs_path).unwrap();
        let mirror_before = std::fs::read(&prefs_path).unwrap();
        // Deserialize the actual wire shape, including legacy optional fields.
        let register = |name: &str, revision| {
            let action = serde_json::from_value(serde_json::json!({
                "kind": "add", "agent_id": "claude", "name": name,
                "model": "  private-registration-model  ", "reasoning": " high ",
            }))
            .unwrap();
            mutate_project_roster(&root, &sessions, action, Some(revision))
        };
        let added = register("  Maple  ", original.revision).unwrap();
        let member = added.members.last().unwrap();
        assert_eq!(member.name, "Maple");
        assert_eq!(member.agent_id.as_deref(), Some("claude"));
        let snapshot = crate::agent_registry::SessionMemberSnapshot::load().unwrap();
        let core = snapshot
            .implementation_core(&member.agent_member_id)
            .unwrap()
            .0;
        assert_eq!(core.model.as_deref(), Some("private-registration-model"));
        assert_eq!(core.reasoning.as_deref(), Some("high"));
        assert_eq!(std::fs::read(&prefs_path).unwrap(), mirror_before);
        assert_eq!(
            crate::load_scheduler_prefs(&prefs_path)
                .unwrap()
                .launch_profile_pool(),
            prefs_before.launch_profile_pool(),
            "registration must not select a launch candidate"
        );
        let registry_before = std::fs::read(crate::agent_registry::path()).unwrap();
        let history_path = history_for_prefs(&prefs_path).unwrap();
        let history_before = std::fs::read(&history_path).unwrap();
        let invalid = serde_json::from_value(serde_json::json!({
            "kind": "add", "agent_id": "codex", "name": "Invalid tuning",
            "model": "private-model", "reasoning": "ultracode",
        }))
        .unwrap();
        assert!(
            mutate_project_roster(&root, &sessions, invalid, Some(added.revision))
                .unwrap_err()
                .contains("unsupported")
        );
        assert_eq!(
            std::fs::read(crate::agent_registry::path()).unwrap(),
            registry_before
        );
        assert_eq!(std::fs::read(&history_path).unwrap(), history_before);
        assert!(uuid::Uuid::parse_str(&member.agent_member_id).is_ok());
        assert!(!original
            .members
            .iter()
            .any(|old| old.agent_member_id == member.agent_member_id));
        assert_eq!(read_project_roster(&root, &sessions).unwrap(), added);
        assert!(locked_history(
            &history_for_prefs(&crate::scheduler_prefs_path_for_repo_path(&root)).unwrap()
        )
        .unwrap()
        .1
        .contains("maple"));
        for name in ["", "  ", "maple", " MAPLE "] {
            assert!(
                register(name, added.revision).is_err(),
                "invalid name {name:?}"
            );
            assert_eq!(read_project_roster(&root, &sessions).unwrap(), added);
        }
        assert!(register("Cedar", original.revision).is_err());
        assert_eq!(read_project_roster(&root, &sessions).unwrap(), added);
        let legacy = serde_json::from_value(serde_json::json!({"kind": "add"})).unwrap();
        let legacy = mutate_project_roster(&root, &sessions, legacy, Some(added.revision)).unwrap();
        assert_ne!(legacy.members.last().unwrap().name.to_lowercase(), "maple");
    }

    /// Every roster transaction asks whether each assignment is still held.
    #[test]
    fn dead_assignments_are_judged_against_one_process_snapshot() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::Resize { size: 2 },
            None,
        )
        .unwrap();
        let pid = std::process::id();
        for token in ["held-a", "held-b"] {
            let member =
                reserve_project_member(&root, &sessions, token, None, None, None, None).unwrap();
            let session = gwt_agent::Session::new(&root, "main", gwt_agent::AgentId::Codex);
            session.save(&sessions).unwrap();
            bind_project_member_session(&root, &member.agent_member_id, token, &session.id)
                .unwrap();
            // This process stands in for the Session's live PTY child.
            let mut runtime = gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Running);
            runtime.child_pid = Some(pid);
            runtime.child_started_at = crate::process::host_process_start_time(pid);
            runtime
                .save(&gwt_agent::runtime_state_path_for_pid(
                    &sessions,
                    pid,
                    &session.id,
                ))
                .unwrap();
        }
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let snapshots = crate::session_inventory::process_snapshots_for_test;

        let before = snapshots();
        let dead = dead_project_assignments(&root, &path, &sessions).unwrap();
        assert!(dead.assignments.is_empty(), "both Sessions are live");
        assert_eq!(snapshots() - before, 1);
    }

    #[test]
    fn a_renamed_machine_still_frees_the_members_its_ended_sessions_held() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::Resize { size: 2 },
            None,
        )
        .unwrap();
        // Both were reserved by a gwt process that is gone, under another
        // machine name. Only the first left its runtime record here.
        let (gone_pid, gone_since) = (4_000_000_000, 1);
        let mut members = Vec::new();
        let mut ended = Vec::new();
        for token in ["ours", "elsewhere"] {
            let member =
                reserve_project_member(&root, &sessions, token, None, None, None, None).unwrap();
            let session = gwt_agent::Session::new(&root, "main", gwt_agent::AgentId::Codex);
            session.save(&sessions).unwrap();
            bind_project_member_session(&root, &member.agent_member_id, token, &session.id)
                .unwrap();
            members.push(member.agent_member_id);
            ended.push(session);
        }
        assert_ne!(members[0], members[1]);
        for session in &mut ended {
            session.update_status(gwt_agent::AgentStatus::Stopped);
            session.save(&sessions).unwrap();
        }
        let mut runtime = gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Stopped);
        runtime.host_started_at = Some(gone_since);
        runtime.child_pid = Some(gone_pid + 1);
        runtime.child_started_at = Some(gone_since);
        runtime
            .save(&gwt_agent::runtime_state_path_for_pid(
                &sessions,
                gone_pid,
                &ended[0].id,
            ))
            .unwrap();
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            for member in &mut prefs.agent_roster.as_mut().unwrap().members {
                let Some(assignment) = member.assignment.as_mut() else {
                    continue;
                };
                assignment.host_id = "old-name".into();
                assignment.host_pid = gone_pid;
                assignment.host_started_at = Some(gone_since);
            }
            Ok(())
        })
        .unwrap();

        let roster = read_project_roster(&root, &sessions).unwrap();
        let held = |id: &String| {
            roster
                .members
                .iter()
                .find(|member| &member.agent_member_id == id)
                .unwrap()
                .assignment
                .is_some()
        };
        assert!(!held(&members[0]), "its Session ended on this machine");
        assert!(
            held(&members[1]),
            "nothing here shows that the other machine's Session ended"
        );
    }

    #[test]
    fn issue_6413_missing_session_cannot_be_recreated_during_roster_commit() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::Resize { size: 2 },
            None,
        )
        .unwrap();
        let mut removed = Vec::new();
        for token in ["removed-a", "removed-b"] {
            let member =
                reserve_project_member(&root, &sessions, token, None, None, None, None).unwrap();
            let session = gwt_agent::Session::new(&root, "main", gwt_agent::AgentId::Codex);
            session.save(&sessions).unwrap();
            bind_project_member_session(&root, &member.agent_member_id, token, &session.id)
                .unwrap();
            removed.push(session);
        }
        for session in &removed {
            std::fs::remove_file(sessions.join(format!("{}.toml", session.id))).unwrap();
        }
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        gwt_agent::with_session_path_lease(&sessions, "another-session", |_| {
            assert!(
                dead_project_assignments(&root, &path, &sessions)
                    .unwrap()
                    .assignments
                    .is_empty(),
                "nested Session operations defer Missing recovery"
            );
            Ok(())
        })
        .unwrap();
        let dead = dead_project_assignments(&root, &path, &sessions).unwrap();
        assert_eq!(dead.assignments.len(), 2);
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            for session in &removed {
                let concurrent = std::thread::scope(|scope| scope.spawn(|| {
                    gwt_agent::with_session_path_lease_wait(
                        &sessions, &session.id, std::time::Duration::ZERO, |_| Ok(()),
                    )
                }).join().unwrap());
                assert!(matches!(concurrent, Err(ref error) if error.kind() == std::io::ErrorKind::WouldBlock),
                    "Session genesis must stay fenced until the prefs transaction commits");
            }
            for member in &mut prefs.agent_roster.as_mut().unwrap().members {
                member.assignment = None;
            }
            Ok(())
        }).unwrap();
        drop(dead);
        for session in removed {
            session
                .save(&sessions)
                .expect("Session lease is released after the roster commit");
        }
    }

    #[test]
    fn issue_6413_new_switch_pin_fences_an_older_dead_assignment_observation() {
        let mut prefs = crate::SchedulerPrefs::default();
        let intent = serde_json::from_value(serde_json::json!({
            "request":{"operation_id":"switch","member_id":"member","expected_roster_revision":1,"target_issue_number":42},
            "source":{"assignment":{"reservation_id":"source","session_id":"removed-session",
                "issue_number":41,"spec_number":null,"delivery_id":null,"host_id":"host","host_pid":1,"host_started_at":2},
                "window_id":"window","claim_id":"claim",
                "confirmation":{"window_id":"window","claim_id":"claim","confirmed_at":"2026-10-26T00:00:00Z"}},
            "stage":"checkpoint_verified","runtime_exit_confirmed":false
        })).unwrap();
        prefs.agent_switch_intents.insert("switch".into(), intent);
        let observed_dead = vec![prefs.agent_switch_intents["switch"]
            .source
            .assignment
            .clone()];
        assert_eq!(
            unpinned_dead_assignments(&prefs, &observed_dead),
            observed_dead
        );

        // The switch can advance after absence is observed without changing
        // the assignment. The writer must consult this newer pin state.
        prefs.agent_switch_intents.get_mut("switch").unwrap().stage =
            crate::scheduler::AgentSwitchStage::StoppingCurrent;
        assert!(unpinned_dead_assignments(&prefs, &observed_dead).is_empty());
        // Issue #8951: a scope written after the capture keeps the pin.
        let mut scoped = observed_dead.clone();
        scoped[0].scope = Some(crate::assignment_scope::AssignmentScope {
            areas: vec!["GUI".into()],
            ..Default::default()
        });
        assert!(unpinned_dead_assignments(&prefs, &scoped).is_empty());
        prefs
            .agent_switch_intents
            .get_mut("switch")
            .unwrap()
            .runtime_exit_confirmed = true;
        assert_eq!(
            unpinned_dead_assignments(&prefs, &observed_dead),
            observed_dead
        );
        let mut saved = serde_json::to_value(&prefs.agent_switch_intents["switch"]).unwrap();
        saved["request"]["disposition"] = serde_json::json!("save_and_return");
        saved["request"]
            .as_object_mut()
            .unwrap()
            .remove("target_issue_number");
        prefs
            .agent_switch_intents
            .insert("switch".into(), serde_json::from_value(saved).unwrap());
        assert!(
            unpinned_dead_assignments(&prefs, &observed_dead).is_empty(),
            "generic reconciliation cannot substitute for the captured return release"
        );
    }

    #[test]
    fn requested_roster_upper_bound_accepts_zero_through_256() {
        for size in [0, 1, 4, 256] {
            assert!(validate_requested_roster_size(size).is_ok());
        }
        assert!(validate_requested_roster_size(257).is_err());
    }

    #[test]
    fn an_exited_physical_child_releases_an_idle_session_for_its_member_restart() {
        const TEST: &str = "agent_names::tests::an_exited_physical_child_releases_an_idle_session_for_its_member_restart";
        if std::env::var_os("GWT_ROSTER_CHILD_WAIT").is_some() {
            use std::io::Read;
            let _ = std::io::stdin().read_to_end(&mut Vec::new());
            return;
        }
        struct OwnedChild(std::process::Child);
        impl Drop for OwnedChild {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let member =
            reserve_project_member(&root, &sessions, "physical-child", None, None, None, None)
                .unwrap();
        let mut session = gwt_agent::Session::new(&root, "main", gwt_agent::AgentId::Codex);
        session.agent_member_id = Some(member.agent_member_id.clone());
        session.agent_name = Some(member.name);
        session.update_status(gwt_agent::AgentStatus::Idle);
        session.save(&sessions).unwrap();
        bind_project_member_session(
            &root,
            &member.agent_member_id,
            "physical-child",
            &session.id,
        )
        .unwrap();
        let mut child = OwnedChild(
            gwt_core::process::resolved_command(gwt_core::process::ProcessPlanRequest::new(
                std::env::current_exe().unwrap(),
            ))
            .unwrap()
            .args(["--exact", TEST])
            .env("GWT_ROSTER_CHILD_WAIT", "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
        );
        let mut runtime = gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Idle);
        runtime.host_started_at = crate::process::host_process_start_time(std::process::id());
        runtime.child_pid = Some(child.0.id());
        runtime.child_started_at = crate::process::host_process_start_time(child.0.id());
        runtime.runtime_incarnation = Some(7);
        assert!(runtime.host_started_at.is_some() && runtime.child_started_at.is_some());
        let path = gwt_agent::runtime_state_path(&sessions, &session.id);
        runtime.save(&path).unwrap();
        assert!(reserve_project_member(
            &root,
            &sessions,
            "while-live",
            None,
            None,
            None,
            Some(&member.agent_member_id)
        )
        .is_err());
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(&root);
        let registered = mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::Add {
                model: None,
                reasoning: None,
                pm_eligible: false,
                agent_id: Some("claude".into()),
                name: Some("Next contributor".into()),
            },
            None,
        )
        .unwrap();
        let next_member = registered.members.last().unwrap().agent_member_id.clone();
        crate::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
            prefs.set_launch_profile_pool(vec![serde_json::from_value(
                serde_json::json!({"agent_id":"claude","agent_member_id":next_member,"model":"sonnet"}),
            )
            .unwrap()]);
            Ok(())
        })
        .unwrap();
        let migrated = read_project_roster(&root, &sessions).unwrap();
        let active = migrated
            .members
            .iter()
            .find(|entry| entry.agent_member_id == member.agent_member_id)
            .unwrap();
        assert_eq!(active.agent_id.as_deref(), Some("codex"));
        assert_eq!(
            active.assignment.as_ref().unwrap().session_id.as_deref(),
            Some(session.id.as_str())
        );
        assert_eq!(migrated.enabled_count(), 2);
        let next = reserve_project_member_for_agent(
            &root,
            &sessions,
            "primary-while-live",
            None,
            None,
            None,
            None,
            "claude",
            None,
        )
        .unwrap();
        assert_ne!(next.agent_member_id, active.agent_member_id);
        release_project_member(
            &root,
            &sessions,
            &next.agent_member_id,
            "primary-while-live",
        )
        .unwrap();
        drop(child.0.stdin.take());
        assert!(child.0.wait().unwrap().success());
        let assignment =
            crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(&root))
                .unwrap()
                .agent_roster
                .unwrap()
                .members
                .into_iter()
                .find(|entry| entry.agent_member_id == member.agent_member_id)
                .unwrap()
                .assignment
                .unwrap();
        runtime.runtime_incarnation = None;
        runtime.save(&path).unwrap();
        assert!(assignment_is_busy(&root, &assignment, &sessions));
        runtime.runtime_incarnation = Some(7);
        runtime.save(&path).unwrap();
        let handshake = gwt_agent::active_launch_handshake_path(&sessions, &session.id);
        std::fs::create_dir_all(handshake.parent().unwrap()).unwrap();
        std::fs::write(&handshake, b"preparing or unreadable").unwrap();
        assert!(assignment_is_busy(&root, &assignment, &sessions));
        std::fs::remove_file(handshake).unwrap();
        let foreign = temp.path().join("foreign-project");
        std::fs::create_dir_all(&foreign).unwrap();
        session.project_state_root = Some(foreign);
        session.agent_id = gwt_agent::AgentId::ClaudeCode;
        session.save(&sessions).unwrap();
        let mut legacy = crate::load_scheduler_prefs(&prefs_path).unwrap();
        legacy.agent_roster.as_mut().unwrap().schema_version = 1;
        let index = legacy
            .agent_roster
            .as_ref()
            .unwrap()
            .members
            .iter()
            .position(|entry| entry.agent_member_id == member.agent_member_id)
            .unwrap();
        legacy.agent_roster.as_mut().unwrap().members[index].agent_id = None;
        let mut profile = legacy.launch_profile_pool()[0].clone();
        profile.agent_id = "codex".into();
        profile.agent_member_id = Some(member.agent_member_id.clone());
        legacy.set_launch_profile_pool(vec![profile]);
        synchronize_roster_tools(&root, &mut legacy, &prefs_path, &sessions, None).unwrap();
        let legacy_member = &legacy.agent_roster.as_ref().unwrap().members[index];
        assert_eq!(legacy_member.agent_id.as_deref(), Some("codex"));
        assert_eq!(legacy_member.assignment.as_ref(), Some(&assignment));
        assert!(
            read_project_roster(&root, &sessions)
                .unwrap()
                .members
                .iter()
                .find(|entry| entry.agent_member_id == member.agent_member_id)
                .unwrap()
                .assignment
                .is_some(),
            "a same-id Session belonging to another project must retain the assignment"
        );
        session.project_state_root = None;
        // Future provider is mutable; an exact Session still must resolve to
        // the assigned member, not merely share its name or Session filename.
        session.agent_member_id = Some(uuid::Uuid::new_v4().to_string());
        session.save(&sessions).unwrap();
        assert!(
            read_project_roster(&root, &sessions).is_err(),
            "a same-project Session with a different member refuses synchronization"
        );
        session.agent_member_id = Some(member.agent_member_id.clone());
        session.agent_id = gwt_agent::AgentId::Codex;
        session.save(&sessions).unwrap();
        let restarted = reserve_project_member(
            &root,
            &sessions,
            "restart",
            None,
            None,
            None,
            Some(&member.agent_member_id),
        )
        .unwrap();
        assert_eq!(restarted.agent_member_id, member.agent_member_id);
        assert_eq!(
            gwt_agent::Session::load(&sessions.join(format!("{}.toml", session.id)))
                .unwrap()
                .status,
            gwt_agent::AgentStatus::Idle
        );
    }

    #[test]
    fn configured_tool_changes_preserve_exact_saved_session_restore() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let member =
            reserve_project_member(&root, &sessions, "first", None, None, None, None).unwrap();
        let mut session = gwt_agent::Session::new(&root, "main", gwt_agent::AgentId::Codex);
        session.agent_member_id = Some(member.agent_member_id.clone());
        session.agent_name = Some(member.name);
        session.update_status(gwt_agent::AgentStatus::Stopped);
        session.save(&sessions).unwrap();
        bind_project_member_session(&root, &member.agent_member_id, "first", &session.id).unwrap();
        let session_path = sessions.join(format!("{}.toml", session.id));
        let before = std::fs::read(&session_path).unwrap();
        let revision = crate::agent_registry::SessionMemberSnapshot::load()
            .unwrap()
            .implementation_core(&member.agent_member_id)
            .unwrap()
            .1;
        let request: MemberTuning = serde_json::from_value(serde_json::json!({
            "member_id": member.agent_member_id, "model": null, "reasoning": null,
            "expected_core_revision": revision, "agent_id": "claude"
        }))
        .unwrap();
        assert!(crate::agent_registry::set_member_tuning(&request)
            .error
            .is_none());
        assert_eq!(
            adopt_project_member_session(&root, &sessions, &mut session).unwrap(),
            Some(member.agent_member_id.clone())
        );
        assert_eq!(
            read_project_roster(&root, &sessions).unwrap().members[0]
                .agent_id
                .as_deref(),
            Some("claude")
        );
        assert!(
            reserve_project_member_for_agent(
                &root,
                &sessions,
                "unproven",
                None,
                None,
                None,
                Some(&member.agent_member_id),
                "codex",
                None
            )
            .is_err(),
            "member ID alone cannot grant old-tool admission"
        );
        let mut changed = session.clone();
        changed.agent_member_id = Some(uuid::Uuid::new_v4().to_string());
        assert_eq!(registered_session_member_id(&changed).unwrap(), None);
        // work-slots AC-011: an id that is gone is no reason to refuse the
        // conversation, and nothing is registered in its place.
        let members = read_project_roster(&root, &sessions).unwrap().members.len();
        assert_eq!(
            adopt_project_member_session(&root, &sessions, &mut changed).unwrap(),
            None
        );
        assert_eq!(
            read_project_roster(&root, &sessions).unwrap().members.len(),
            members
        );
        let config = crate::session_launch::launch_config_to_go_on(
            &changed,
            &crate::conversation_move::ConversationMove::Resume,
        );
        assert!(!config.env_vars.contains_key("GWT_AGENT_MEMBER_ID"));
        assert!(reserve_project_member_for_session(
            &root, &sessions, "changed", None, None, &changed
        )
        .is_err());
        let foreign = temp.path().join("foreign");
        std::fs::create_dir_all(&foreign).unwrap();
        assert!(reserve_project_member_for_session(
            &foreign, &sessions, "foreign", None, None, &session
        )
        .is_err());
        let restored =
            reserve_project_member_for_session(&root, &sessions, "restored", None, None, &session)
                .unwrap();
        assert_eq!(restored.agent_member_id, member.agent_member_id);
        assert_eq!(std::fs::read(session_path).unwrap(), before);
        assert_eq!(session.agent_id, gwt_agent::AgentId::Codex);
    }

    #[test]
    fn legacy_adoption_retries_the_exact_session_after_interrupted_save() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let project = temp.path().join("repo");
        std::fs::create_dir_all(&project).unwrap();
        read_project_roster(&project, &gwt_core::paths::gwt_sessions_dir()).unwrap();
        let mut original =
            gwt_agent::Session::new(&project, "work/legacy", gwt_agent::AgentId::Codex);
        original.agent_name = Some("Legacy named contributor".into());
        original.update_status(gwt_agent::AgentStatus::Stopped);
        original.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let mut first = original.clone();
        let id = adopt_project_member_session(
            &project,
            &gwt_core::paths::gwt_sessions_dir(),
            &mut first,
        )
        .unwrap()
        .unwrap();
        // Reproduce the durable half-commit: roster saved, Session CAS did not.
        original.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let recovered = adopt_project_member_session(
            &project,
            &gwt_core::paths::gwt_sessions_dir(),
            &mut original,
        )
        .unwrap()
        .unwrap();
        assert_eq!(recovered, id);
        let mut unrelated = original.clone();
        unrelated.id = uuid::Uuid::new_v4().to_string();
        unrelated.agent_member_id = None;
        unrelated
            .save(&gwt_core::paths::gwt_sessions_dir())
            .unwrap();
        assert!(
            adopt_project_member_session(
                &project,
                &gwt_core::paths::gwt_sessions_dir(),
                &mut unrelated
            )
            .is_err(),
            "a same-name different Session cannot inherit the member"
        );
    }

    #[test]
    fn scheduled_issue_uses_its_exact_member_after_preferences_reload() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let roster = mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::Resize { size: 2 },
            None,
        )
        .unwrap();
        let target = &roster.members[1];
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let mut value = serde_json::to_value(crate::load_scheduler_prefs(&path).unwrap()).unwrap();
        value["terminal_queues"] = serde_json::json!({crate::process::current_hostname(): {
            "entries": [{"number":42,"queued_at":"2026-10-25T00:00:00Z","queued_by":"test"}],
            "last_seen_at":null
        }});
        value["agent_issue_schedule"] = serde_json::json!({"revision":1,"reservations":[{
            "host_id":crate::process::current_hostname(),"agent_member_id":target.agent_member_id,
            "issue_number":42,"reason":"assigned_by_you"
        }]});
        let prefs = serde_json::from_value(value).unwrap();
        crate::save_scheduler_prefs(&path, &prefs).unwrap();
        let selected = reserve_project_member(
            &root,
            &sessions,
            "scheduled-launch",
            Some(42),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            selected.agent_member_id, target.agent_member_id,
            "saved reservation must select the scheduled member instead of the first idle member"
        );
        assert_eq!(selected.name, target.name);
    }

    #[test]
    fn restored_legacy_session_seeds_the_configured_member_without_an_extra_identity() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let project = temp.path().join("repo");
        std::fs::create_dir_all(&project).unwrap();
        let mut session =
            gwt_agent::Session::new(&project, "work/legacy", gwt_agent::AgentId::Codex);
        session.agent_name = Some("Ada".into());
        session.update_status(gwt_agent::AgentStatus::Stopped);
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let id = adopt_project_member_session(
            &project,
            &gwt_core::paths::gwt_sessions_dir(),
            &mut session,
        )
        .unwrap()
        .unwrap();
        let roster = read_project_roster(&project, &gwt_core::paths::gwt_sessions_dir()).unwrap();
        assert_eq!(roster.members.len(), 1);
        assert_eq!(session.agent_member_id.as_ref(), Some(&id));
        assert_eq!(
            Some(&roster.members[0].agent_member_id),
            registered_session_member_id(&session).unwrap().as_ref()
        );
        assert_eq!(roster.members[0].name, "Ada");
    }

    #[test]
    fn roster_identity_and_capacity_survive_process_restart() {
        const TEST: &str =
            "agent_names::tests::roster_identity_and_capacity_survive_process_restart";
        if let Ok(stage) = std::env::var("GWT_ROSTER_TEST_STAGE") {
            let root = std::path::PathBuf::from(std::env::var_os("GWT_ROSTER_TEST_ROOT").unwrap());
            let _home = gwt_core::test_support::ScopedGwtHome::set(root.join("home"));
            let project = root.join("repo");
            std::fs::create_dir_all(&project).unwrap();
            let sessions = gwt_core::paths::gwt_sessions_dir();
            if stage == "write" {
                mutate_project_roster(
                    &project,
                    &gwt_core::paths::gwt_sessions_dir(),
                    AgentRosterAction::Resize { size: 2 },
                    None,
                )
                .unwrap();
                let member = reserve_project_member(
                    &project,
                    &gwt_core::paths::gwt_sessions_dir(),
                    "restart-reservation",
                    Some(4777),
                    Some(4777),
                    None,
                    None,
                )
                .unwrap();
                let mut session =
                    gwt_agent::Session::new(&project, "work/restart", gwt_agent::AgentId::Codex);
                session.id = "restart-member".into();
                session.agent_name = Some(member.name);
                session.agent_member_id = Some(member.agent_member_id.clone());
                session.update_status(gwt_agent::AgentStatus::Stopped);
                session.save(&sessions).unwrap();
                bind_project_member_session(
                    &project,
                    &member.agent_member_id,
                    "restart-reservation",
                    &session.id,
                )
                .unwrap();
            } else {
                let roster =
                    read_project_roster(&project, &gwt_core::paths::gwt_sessions_dir()).unwrap();
                let session =
                    gwt_agent::Session::load(&sessions.join("restart-member.toml")).unwrap();
                let member = roster
                    .members
                    .iter()
                    .find(|member| {
                        Some(&member.agent_member_id) == session.agent_member_id.as_ref()
                    })
                    .unwrap();
                assert_eq!(Some(&member.name), session.agent_name.as_ref());
                assert_eq!(roster.enabled_count(), 2);
                let config = crate::session_launch::launch_config_from_persisted_session(&session);
                assert_eq!(
                    config.env_vars.get("GWT_AGENT_MEMBER_ID"),
                    session.agent_member_id.as_ref()
                );
            }
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let run = |stage: &str| {
            let output = gwt_core::process::resolved_command(
                gwt_core::process::ProcessPlanRequest::new(std::env::current_exe().unwrap()),
            )
            .unwrap()
            .args(["--exact", TEST, "--nocapture"])
            .env("GWT_ROSTER_TEST_STAGE", stage)
            .env("GWT_ROSTER_TEST_ROOT", temp.path())
            .output()
            .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        run("write");
        let path = crate::scheduler_prefs_path_for_repo_path(&temp.path().join("repo"));
        let before = crate::load_scheduler_prefs(&path)
            .unwrap()
            .agent_roster
            .unwrap();
        run("read");
        let after = crate::load_scheduler_prefs(&path)
            .unwrap()
            .agent_roster
            .unwrap();
        let identities = |roster: AgentRoster| {
            roster
                .members
                .into_iter()
                .map(|member| (member.agent_member_id, member.name))
                .collect::<Vec<_>>()
        };
        assert_eq!(identities(before), identities(after));
    }

    #[test]
    fn selected_member_skips_unrelated_spec_history() {
        use crate::scheduler_worker::SPEC_OWNER_PROBES;
        use gwt_core::test_support::{fixture_git_command, ScopedGwtHome};

        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        for args in [
            &["init"][..],
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/fixture/roster.git",
            ],
        ] {
            assert!(fixture_git_command(&root)
                .args(args)
                .output()
                .unwrap()
                .status
                .success());
        }
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let roster = read_project_roster(&root, &sessions).unwrap();
        let member = &roster.members[0].agent_member_id;
        let mut old = gwt_agent::Session::new(&root, "work/old", gwt_agent::AgentId::Codex);
        old.project_state_root = Some(root.clone());
        old.agent_member_id = Some(member.clone());
        old.linked_issue_number = Some(901);
        old.update_status(gwt_agent::AgentStatus::Stopped);
        old.save(&sessions).unwrap();
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            prefs.execution_environments = vec![crate::scheduler::ProjectExecutionEnvironment {
                environment_id: "codex".into(),
                tool: "codex".into(),
                ..Default::default()
            }];
            Ok(())
        })
        .unwrap();

        // Verify the fixture reaches the history lookup without a selection.
        SPEC_OWNER_PROBES.take();
        previous_spec_member(&root, &sessions, 42);
        assert_eq!(SPEC_OWNER_PROBES.take(), vec![901]);
        let reserved = reserve_project_member_for_agent(
            &root,
            &sessions,
            "selected",
            Some(42),
            Some(42),
            None,
            None,
            "codex",
            Some(member),
        )
        .unwrap();
        assert_eq!(&reserved.agent_member_id, member);
        assert_eq!(SPEC_OWNER_PROBES.take(), Vec::<u64>::new());
    }

    #[test]
    fn delivery_reservation_rechecks_environment_switch_on_replay() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let roster = read_project_roster(&root, &sessions).unwrap();
        let member = &roster.members[0].agent_member_id;
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            prefs.execution_environments = ["codex", "claude"]
                .map(|tool| crate::scheduler::ProjectExecutionEnvironment {
                    environment_id: tool.into(),
                    tool: tool.into(),
                    ..Default::default()
                })
                .to_vec();
            let named = serde_json::from_value(serde_json::json!({"tool": "codex"})).unwrap();
            prefs
                .set_issue_work_settings(42, named, crate::scheduler::WorkSettingsAuthor::Pm)
                .unwrap();
            prefs.pending_launch_deliveries.push(
                serde_json::from_value(serde_json::json!({
                    "delivery_id":"delivery", "issue_number":42, "claim_id":"claim",
                    "branch_name":"work/issue-42", "linked_issue_kind":"issue",
                    "created_at":"2026-12-14T01:00:00Z", "agent_member_id": member
                }))
                .unwrap(),
            );
            Ok(())
        })
        .unwrap();
        let reserve = |tool| {
            reserve_project_member_for_agent(
                &root,
                &sessions,
                "reservation",
                Some(42),
                None,
                Some("delivery"),
                None,
                tool,
                Some(member),
            )
        };
        let store = crate::execution_environments::path();
        std::fs::create_dir_all(store.parent().unwrap()).unwrap();
        std::fs::write(&store, "{").unwrap();
        assert!(reserve("claude").is_err(), "unreadable environment store");
        assert_eq!(read_project_roster(&root, &sessions).unwrap(), roster);
        std::fs::remove_file(&store).unwrap();
        let first = reserve("codex").unwrap();
        let pending = || {
            crate::load_scheduler_prefs(&path)
                .unwrap()
                .pending_launch_deliveries
                .remove(0)
        };
        assert_eq!(pending().environment_switch, None);
        let hold = |held: bool| {
            crate::try_mutate_scheduler_prefs(&path, |prefs| {
                prefs.provider_quota_holds.clear();
                if held {
                    let until = "2999-01-01T00:00:00Z".to_string();
                    prefs.provider_quota_holds.insert("codex".into(), until);
                }
                Ok(())
            })
            .unwrap();
        };
        hold(true);
        assert_eq!(reserve("claude").unwrap(), first);
        assert_eq!(
            pending().environment_switch,
            Some(("codex".into(), "claude".into()))
        );
        hold(false);
        assert_eq!(reserve("codex").unwrap(), first);
        assert_eq!(pending().environment_switch, None);
    }

    #[test]
    fn review_reservation_excludes_every_implementer_and_requires_readable_history() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        let sessions = gwt_core::paths::gwt_sessions_dir();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&sessions).unwrap();
        let roster = mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::Resize { size: 3 },
            None,
        )
        .unwrap();
        let reserve =
            |token| reserve_review_member(&root, &sessions, token, 42, "codex", &HashSet::new());
        assert!(reserve("empty").is_none());
        for (index, issue, review) in [
            (0, 42, false),
            (1, 42, false),
            (2, 43, false),
            (2, 42, true),
        ] {
            let mut session =
                gwt_agent::Session::new(&root, "work/test", gwt_agent::AgentId::Codex);
            session.project_state_root = Some(root.clone());
            session.linked_issue_number = Some(issue);
            session.review_dispatch = review;
            session.agent_member_id = Some(roster.members[index].agent_member_id.clone());
            session.update_status(gwt_agent::AgentStatus::Stopped);
            session.save(&sessions).unwrap();
        }
        let other = temp.path().join("other");
        std::fs::create_dir_all(&other).unwrap();
        let mut foreign = gwt_agent::Session::new(&other, "work/test", gwt_agent::AgentId::Codex);
        foreign.project_state_root = Some(other);
        foreign.linked_issue_number = Some(42);
        foreign.agent_member_id = Some(roster.members[2].agent_member_id.clone());
        foreign.save(&sessions).unwrap();
        let reviewer = reserve("first").unwrap();
        assert_eq!(reviewer.agent_member_id, roster.members[2].agent_member_id);
        assert_eq!(
            reviewer.assignment.unwrap().role,
            AgentAssignmentRole::Review
        );
        assert!(reserve("concurrent").is_none());
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let prefs = crate::load_scheduler_prefs(&path).unwrap();
        let profile = serde_json::from_value(serde_json::json!({
            "agent_id":"codex", "agent_member_id": reviewer.agent_member_id,
        }))
        .unwrap();
        validate_registered_profiles(&prefs, &[profile]).unwrap();
        let occupied = prefs.agent_roster.as_ref().unwrap();
        assert_eq!(
            occupied.implementation_enabled_count(),
            3,
            "a busy review uses one slot without shrinking the shared cap"
        );
        assert!(!occupied.members[2].implementation_eligible());
        release_project_member(&root, &sessions, &reviewer.agent_member_id, "first").unwrap();
        std::fs::write(sessions.join("unreadable.toml"), "invalid = [").unwrap();
        assert!(reserve("partial").is_none());
    }

    #[test]
    fn direct_reservation_skips_older_spec_owner_when_latest_is_busy() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let roster = mutate_project_roster(
            &root,
            &sessions,
            AgentRosterAction::Resize { size: 3 },
            None,
        )
        .unwrap();
        let older = &roster.members[2].agent_member_id;
        reserve_project_member(
            &root,
            &sessions,
            "older",
            Some(42),
            Some(42),
            None,
            Some(older),
        )
        .unwrap();
        release_project_member(&root, &sessions, older, "older").unwrap();

        let mut latest = gwt_agent::Session::new(&root, "work/x", gwt_agent::AgentId::Codex);
        latest.project_state_root = Some(root.clone());
        latest.agent_member_id = Some(roster.members[0].agent_member_id.clone());
        latest.linked_issue_number = Some(42);
        latest.update_status(gwt_agent::AgentStatus::Stopped);
        latest.save(&sessions).unwrap();
        let busy =
            reserve_project_member(&root, &sessions, "busy", Some(7), Some(7), None, None).unwrap();
        assert_eq!(
            previous_spec_member(&root, &sessions, 42),
            Some(busy.agent_member_id)
        );

        let next = reserve_project_member(&root, &sessions, "next", Some(42), Some(42), None, None)
            .unwrap();
        assert_eq!(next.agent_member_id, roster.members[1].agent_member_id);
    }

    #[test]
    fn roster_transactions_reuse_members_after_assignments_end_and_fence_replays() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let first = read_project_roster(&root, &gwt_core::paths::gwt_sessions_dir()).unwrap();
        assert_eq!(first.enabled_count(), 1);
        let two = mutate_project_roster(
            &root,
            &gwt_core::paths::gwt_sessions_dir(),
            AgentRosterAction::Add {
                model: None,
                reasoning: None,
                pm_eligible: false,
                agent_id: None,
                name: None,
            },
            Some(first.revision),
        )
        .unwrap();
        assert_eq!(two.enabled_count(), 2);
        let selected = reserve_project_member(
            &root,
            &gwt_core::paths::gwt_sessions_dir(),
            "one",
            Some(1),
            Some(9),
            Some("delivery"),
            None,
        )
        .unwrap();
        let replay = reserve_project_member(
            &root,
            &gwt_core::paths::gwt_sessions_dir(),
            "different",
            Some(1),
            Some(9),
            Some("delivery"),
            None,
        )
        .unwrap();
        assert_eq!(
            selected, replay,
            "response loss keeps the exact reservation"
        );
        let other = reserve_project_member(
            &root,
            &gwt_core::paths::gwt_sessions_dir(),
            "two",
            Some(2),
            None,
            None,
            None,
        )
        .unwrap();
        assert_ne!(selected.agent_member_id, other.agent_member_id);
        assert!(reserve_project_member(
            &root,
            &gwt_core::paths::gwt_sessions_dir(),
            "three",
            Some(3),
            None,
            None,
            None
        )
        .is_err());
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        assert!(mutate_project_roster(
            &root,
            &gwt_core::paths::gwt_sessions_dir(),
            AgentRosterAction::Add {
                model: None,
                reasoning: None,
                pm_eligible: false,
                agent_id: None,
                name: None
            },
            Some(first.revision)
        )
        .is_err());
        release_project_member(
            &root,
            &gwt_core::paths::gwt_sessions_dir(),
            &selected.agent_member_id,
            "stale-reservation",
        )
        .unwrap();
        assert!(
            read_project_roster(&root, &gwt_core::paths::gwt_sessions_dir())
                .unwrap()
                .members[0]
                .assignment
                .is_some()
        );
        release_project_member(
            &root,
            &gwt_core::paths::gwt_sessions_dir(),
            &other.agent_member_id,
            "two",
        )
        .unwrap();
        let available = reserve_project_member(
            &root,
            &gwt_core::paths::gwt_sessions_dir(),
            "three",
            Some(3),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(available.agent_member_id, other.agent_member_id);
        release_project_member(
            &root,
            &gwt_core::paths::gwt_sessions_dir(),
            &available.agent_member_id,
            "three",
        )
        .unwrap();
        release_project_member(
            &root,
            &gwt_core::paths::gwt_sessions_dir(),
            &selected.agent_member_id,
            "one",
        )
        .unwrap();
        let restored = mutate_project_roster(
            &root,
            &gwt_core::paths::gwt_sessions_dir(),
            AgentRosterAction::Resize { size: 2 },
            None,
        )
        .unwrap();
        assert_eq!(restored.members[0].name, first.members[0].name);
        let preferred = reserve_project_member(
            &root,
            &gwt_core::paths::gwt_sessions_dir(),
            "next",
            Some(4),
            Some(9),
            None,
            None,
        )
        .unwrap();
        assert_eq!(preferred.agent_member_id, selected.agent_member_id);
        release_project_member(
            &root,
            &gwt_core::paths::gwt_sessions_dir(),
            &preferred.agent_member_id,
            "next",
        )
        .unwrap();

        // Another SPEC must not erase a member's earlier SPEC ownership.
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let held =
            reserve_project_member(&root, &sessions, "held-z", Some(90), Some(90), None, None)
                .unwrap();
        let x = reserve_project_member(&root, &sessions, "history-x", Some(9), Some(9), None, None)
            .unwrap();
        assert_ne!(x.agent_member_id, restored.members[0].agent_member_id);
        let mut x_session = gwt_agent::Session::new(&root, "work/x", gwt_agent::AgentId::Codex);
        x_session.project_state_root = Some(root.clone());
        x_session.agent_member_id = Some(x.agent_member_id.clone());
        x_session.agent_name = Some(x.name.clone());
        x_session.linked_issue_number = Some(9);
        x_session.update_status(gwt_agent::AgentStatus::Stopped);
        x_session.save(&sessions).unwrap();
        bind_project_member_session(&root, &x.agent_member_id, "history-x", &x_session.id).unwrap();
        release_project_member(&root, &sessions, &x.agent_member_id, "history-x").unwrap();
        let y = reserve_project_member(
            &root,
            &sessions,
            "history-y",
            Some(10),
            Some(10),
            None,
            None,
        )
        .unwrap();
        assert_eq!(y.agent_member_id, x.agent_member_id);
        release_project_member(&root, &sessions, &y.agent_member_id, "history-y").unwrap();
        release_project_member(&root, &sessions, &held.agent_member_id, "held-z").unwrap();
        let x_again = reserve_project_member(
            &root,
            &sessions,
            "history-x-again",
            Some(9),
            Some(9),
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            x_again.agent_member_id, x.agent_member_id,
            "X -> Y -> idle -> X must prefer X's previous member over the first roster row"
        );
        release_project_member(
            &root,
            &sessions,
            &x_again.agent_member_id,
            "history-x-again",
        )
        .unwrap();
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            let member = prefs
                .agent_roster
                .as_mut()
                .unwrap()
                .members
                .iter_mut()
                .find(|member| member.agent_member_id == other.agent_member_id)
                .unwrap();
            member.assignment = Some(AgentMemberAssignment {
                role: Default::default(),
                pm_profile_revision: None,
                project_key: Some(gwt_core::paths::project_scope_hash(&root).to_string()),
                reservation_id: "lost-host".into(),
                session_id: None,
                issue_number: Some(8),
                spec_number: None,
                delivery_id: Some("recover-delivery".into()),
                host_id: crate::process::current_hostname(),
                host_pid: i32::MAX as u32,
                host_started_at: None,
                scope: None,
                restore: None,
                succeeded_sessions: Vec::new(),
            });
            Ok(())
        })
        .unwrap();
        let recovered = reserve_project_member(
            &root,
            &gwt_core::paths::gwt_sessions_dir(),
            "recovery",
            Some(8),
            None,
            Some("recover-delivery"),
            None,
        )
        .unwrap();
        assert_eq!(
            recovered.agent_member_id, other.agent_member_id,
            "a dead materializer's delivery retains its selected member"
        );
        let persisted = crate::load_scheduler_prefs(&path)
            .unwrap()
            .agent_roster
            .unwrap();
        assert_eq!(
            persisted,
            read_project_roster(&root, &gwt_core::paths::gwt_sessions_dir()).unwrap()
        );
        let another_root = temp.path().join("another");
        std::fs::create_dir_all(&another_root).unwrap();
        let mut shared_people = persisted.members.clone();
        for member in &mut shared_people {
            member.assignment = None;
            member.pm_project_key = None;
            member.last_issue_number = None;
            member.last_spec_number = None;
            member.last_owner_project_key = None;
        }
        assert_eq!(
            read_project_roster(&another_root, &gwt_core::paths::gwt_sessions_dir())
                .unwrap()
                .members,
            shared_people,
            "another project observes the same people without inheriting their assignments"
        );
    }

    #[test]
    fn adding_a_member_preserves_registered_identities() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let roster = mutate_project_roster(
            &root,
            &gwt_core::paths::gwt_sessions_dir(),
            AgentRosterAction::Resize { size: 2 },
            None,
        )
        .unwrap();
        assert!(roster
            .members
            .iter()
            .all(|member| member.agent_id.as_deref() == Some("codex")));
        let saved =
            crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(&root)).unwrap();
        assert_eq!(saved.agent_roster.as_ref(), Some(&roster));
        let added = mutate_project_roster(
            &root,
            &gwt_core::paths::gwt_sessions_dir(),
            AgentRosterAction::Add {
                model: None,
                reasoning: None,
                pm_eligible: false,
                agent_id: None,
                name: None,
            },
            None,
        )
        .unwrap();
        assert_eq!(added.members.len(), 3);
        assert_eq!(&added.members[..2], roster.members.as_slice());
        let unchanged = mutate_project_roster(
            &root,
            &gwt_core::paths::gwt_sessions_dir(),
            AgentRosterAction::Resize { size: 1 },
            Some(added.revision),
        )
        .unwrap();
        assert_eq!(
            unchanged, added,
            "a lower capacity request cannot park members"
        );
    }

    #[test]
    fn competing_projects_can_reserve_the_same_member_without_sharing_their_assignments() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(&home);
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let roster = read_project_roster(&root, &gwt_core::paths::gwt_sessions_dir()).unwrap();
        let second_root = temp.path().join("other-repo");
        std::fs::create_dir_all(&second_root).unwrap();
        let second =
            read_project_roster(&second_root, &gwt_core::paths::gwt_sessions_dir()).unwrap();
        assert_eq!(
            roster.members, second.members,
            "both projects share one registered roster"
        );
        crate::machine_agent_settings::set(
            Some(2),
            crate::scheduler::SchedulerMaxActiveChangeSource::JsonOperation,
            "2026-11-10T00:00:00Z",
        )
        .unwrap();
        let gate = std::sync::Barrier::new(2);
        let results = std::thread::scope(|scope| {
            let handles: Vec<_> = [(&root, "first"), (&second_root, "second")]
                .into_iter()
                .map(|(root, reservation)| {
                    let (home, gate) = (&home, &gate);
                    scope.spawn(move || {
                        let _home = gwt_core::test_support::ScopedGwtHome::set(home);
                        gate.wait();
                        reserve_project_member(
                            root,
                            &gwt_core::paths::gwt_sessions_dir(),
                            reservation,
                            None,
                            None,
                            None,
                            None,
                        )
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 2);
        assert_eq!(
            results[0].as_ref().unwrap().agent_member_id,
            results[1].as_ref().unwrap().agent_member_id
        );
        let sessions = gwt_core::paths::gwt_sessions_dir();
        assert!(
            reserve_project_member(&root, &sessions, "duplicate", None, None, None, None).is_err()
        );
        let before_b = read_project_roster(&second_root, &sessions).unwrap();
        assert_eq!(
            before_b.members[0]
                .assignment
                .as_ref()
                .unwrap()
                .reservation_id,
            "second"
        );
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(&root);
        crate::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
            let assignment = prefs.agent_roster.as_mut().unwrap().members[0]
                .assignment
                .as_mut()
                .unwrap();
            assignment.host_pid = 0;
            assignment.host_started_at = None;
            Ok(())
        })
        .unwrap();
        crate::try_mutate_scheduler_prefs(&prefs_path, |prefs| {
            prefs.agent_roster.as_mut().unwrap().members[0].assignment =
                results[0].as_ref().unwrap().assignment.clone();
            Ok(())
        })
        .unwrap();
        release_project_member(
            &root,
            &sessions,
            &roster.members[0].agent_member_id,
            "first",
        )
        .unwrap();
        assert_eq!(
            read_project_roster(&second_root, &sessions)
                .unwrap()
                .members,
            before_b.members
        );
        assert_eq!(
            read_project_roster(&root, &gwt_core::paths::gwt_sessions_dir())
                .unwrap()
                .members[0]
                .agent_member_id,
            roster.members[0].agent_member_id
        );
        crate::machine_agent_settings::set(
            None,
            crate::scheduler::SchedulerMaxActiveChangeSource::JsonOperation,
            "2026-11-10T00:03:00Z",
        )
        .unwrap();
        assert!(
            reserve_project_member(&second_root, &sessions, "second", None, None, None, None)
                .is_ok(),
            "an existing reservation remains replayable without a fresh sample"
        );
    }

    #[test]
    fn common_registry_resolves_old_session_identity_without_rebinding_or_foreign_release() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("project-a");
        let other = temp.path().join("project-b");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let old_id = "44444444-4444-4444-8444-444444444444";
        let mut session = gwt_agent::Session::new(&root, "main", gwt_agent::AgentId::Codex);
        session.agent_member_id = Some(old_id.into());
        session.agent_name = Some("Maple".into());
        session.linked_issue_number = Some(42);
        session.save(&sessions).unwrap();
        let session_path = sessions.join(format!("{}.toml", session.id));
        let original_session = std::fs::read(&session_path).unwrap();
        let mut value = serde_json::to_value(crate::SchedulerPrefs::default()).unwrap();
        value["agent_roster"] = serde_json::json!({
            "schema_version":1,"revision":3,"members":[{
                "agent_member_id":old_id,"agent_id":"codex","name":"Maple","enabled":true,
                "created_at":"2026-10-01T00:00:00Z","assignment":{
                    "reservation_id":"legacy-reservation","session_id":session.id,
                    "issue_number":42,"spec_number":42,"delivery_id":null,
                    "host_id":"unobservable-imported-host","host_pid":77,"host_started_at":null
                }
            }]
        });
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        crate::save_scheduler_prefs(&path, &serde_json::from_value(value).unwrap()).unwrap();
        let roster = read_project_roster(&root, &sessions).unwrap();
        let global = &roster.members[0].agent_member_id;
        assert_ne!(
            global, old_id,
            "old source identity is retained through its explicit alias"
        );
        assert_eq!(
            adopt_project_member_session(&root, &sessions, &mut session)
                .unwrap()
                .as_ref(),
            Some(global)
        );
        assert_eq!(session.agent_member_id.as_deref(), Some(old_id));
        assert_eq!(std::fs::read(&session_path).unwrap(), original_session);
        assert_eq!(
            previous_spec_member(&root, &sessions, 42).as_ref(),
            Some(global)
        );
        let other_roster = read_project_roster(&other, &sessions).unwrap();
        assert!(other_roster
            .members
            .iter()
            .any(|member| { &member.agent_member_id == global && member.assignment.is_none() }));
        assert_eq!(
            crate::agent_registry::SessionMemberSnapshot::load()
                .unwrap()
                .assignments_for_member(global)
                .unwrap()
                .len(),
            1
        );
        let other_path = crate::scheduler_prefs_path_for_repo_path(&other);
        let before = (
            std::fs::read(&path).unwrap(),
            std::fs::read(&other_path).unwrap(),
        );
        assert!(adopt_project_member_session(&other, &sessions, &mut session).is_err());
        release_project_member(&other, &sessions, global, "legacy-reservation").unwrap();
        assert!(
            bind_project_member_session(&other, global, "legacy-reservation", &session.id).is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), before.0);
        assert_eq!(std::fs::read(&other_path).unwrap(), before.1);
        assert_eq!(std::fs::read(&session_path).unwrap(), original_session);
    }

    #[test]
    fn pm_selection_is_local_while_the_registered_member_is_shared() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let first = read_project_roster(&a, &sessions).unwrap();
        let added = mutate_project_roster(
            &a,
            &sessions,
            AgentRosterAction::Add {
                model: None,
                reasoning: None,
                agent_id: Some("codex".into()),
                name: Some("Shared PM".into()),
                pm_eligible: true,
            },
            Some(first.revision),
        )
        .unwrap();
        let id = added.members.last().unwrap().agent_member_id.clone();
        mutate_project_roster(
            &a,
            &sessions,
            AgentRosterAction::SelectPm {
                member_id: id.clone(),
            },
            Some(added.revision),
        )
        .unwrap();
        let in_b = read_project_roster(&b, &sessions).unwrap();
        assert!(in_b
            .members
            .iter()
            .find(|member| member.agent_member_id == id)
            .unwrap()
            .implementation_eligible());
        let selected_b = mutate_project_roster(
            &b,
            &sessions,
            AgentRosterAction::SelectPm {
                member_id: id.clone(),
            },
            Some(in_b.revision),
        )
        .unwrap();
        assert_eq!(
            selected_b
                .members
                .iter()
                .find(|member| member.agent_member_id == id)
                .unwrap()
                .pm_project_key
                .as_deref(),
            Some(gwt_core::paths::project_scope_hash(&b).as_str())
        );
        let in_a = read_project_roster(&a, &sessions).unwrap();
        assert_eq!(
            in_a.members
                .iter()
                .find(|member| member.agent_member_id == id)
                .unwrap()
                .pm_project_key
                .as_deref(),
            Some(gwt_core::paths::project_scope_hash(&a).as_str())
        );
    }

    fn with_rosterless_live_sources(
        check: impl FnOnce(&Path, &Path, &mut [(std::path::PathBuf, gwt_agent::Session, Vec<u8>)]),
    ) {
        struct OwnedChild(std::process::Child);
        impl Drop for OwnedChild {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let first = temp.path().join("project-with-roster");
        std::fs::create_dir_all(&first).unwrap();
        let first_path = crate::scheduler_prefs_path_for_repo_path(&first);
        std::fs::create_dir_all(first_path.parent().unwrap()).unwrap();
        let mut initial = serde_json::to_value(crate::SchedulerPrefs::default()).unwrap();
        initial["agent_roster"] = serde_json::json!({"schema_version":1,"revision":1,
            "members":[{"agent_member_id":"44444444-4444-4444-8444-444444444444",
                "agent_id":"codex","name":"Maple","enabled":true,
                "created_at":"2026-10-01T00:00:00Z"}]});
        std::fs::write(&first_path, serde_json::to_vec(&initial).unwrap()).unwrap();
        let mut children = Vec::new();
        let mut retained = Vec::new();
        for (name, old_id) in [
            ("Cedar", Some("55555555-5555-4555-8555-555555555555")),
            ("Pine", None),
        ] {
            let root = temp.path().join(name);
            std::fs::create_dir_all(&root).unwrap();
            let path = crate::scheduler_prefs_path_for_repo_path(&root);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(
                &path,
                serde_json::to_vec(&crate::SchedulerPrefs::default()).unwrap(),
            )
            .unwrap();
            let mut session = gwt_agent::Session::new(&root, "main", gwt_agent::AgentId::Codex);
            session.agent_member_id = old_id.map(str::to_string);
            session.agent_name = Some(name.into());
            session.linked_issue_number = Some(42);
            session.update_status(gwt_agent::AgentStatus::Idle);
            session.save(&sessions).unwrap();
            let child = OwnedChild(
                gwt_core::process::resolved_command(gwt_core::process::ProcessPlanRequest::new(std::env::current_exe().unwrap()))
                    .unwrap()
                    .args(["--exact", "agent_names::tests::an_exited_physical_child_releases_an_idle_session_for_its_member_restart"])
                    .env("GWT_ROSTER_CHILD_WAIT", "1")
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn().unwrap(),
            );
            let mut runtime = gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Idle);
            runtime.host_started_at = crate::process::host_process_start_time(std::process::id());
            runtime.child_pid = Some(child.0.id());
            runtime.child_started_at = crate::process::host_process_start_time(child.0.id());
            runtime.runtime_incarnation = Some(7);
            assert!(runtime.host_started_at.is_some() && runtime.child_started_at.is_some());
            runtime
                .save(&gwt_agent::runtime_state_path(&sessions, &session.id))
                .unwrap();
            let bytes = std::fs::read(sessions.join(format!("{}.toml", session.id))).unwrap();
            children.push(child);
            retained.push((root, session, bytes));
        }
        let observed = observed_project_member_seeds(&sessions).unwrap();
        for (root, session, _) in &retained {
            assert!(
                observed[&gwt_core::paths::project_scope_hash(root).to_string()]
                    .iter()
                    .any(|member| member.origin_session_id.as_deref() == Some(session.id.as_str())),
                "the fixture has an independently observed live implementation Session"
            );
        }
        check(&first, &sessions, &mut retained);
        drop(children);
    }

    #[test]
    fn rosterless_live_members_are_seeded_before_another_project_activates() {
        with_rosterless_live_sources(|first, sessions, retained| {
            let registry_before = std::fs::read(crate::agent_registry::path()).ok();
            let source_paths: Vec<_> = std::iter::once(first.to_path_buf())
                .chain(retained.iter().map(|(root, _, _)| root.clone()))
                .map(|root| crate::scheduler_prefs_path_for_repo_path(&root))
                .collect();
            let sources_before: Vec<_> = source_paths
                .iter()
                .map(|path| std::fs::read(path).unwrap())
                .collect();
            let original = retained[0].1.clone();
            retained[0].1.repo_hash = Some(gwt_core::paths::project_scope_hash(first).to_string());
            retained[0].1.save(sessions).unwrap();
            let session_path = sessions.join(format!("{}.toml", original.id));
            let stale_session = std::fs::read(&session_path).unwrap();
            let error = read_project_roster(first, sessions).unwrap_err();
            assert!(error.contains("Live Agent Session project identity changed"));
            assert_eq!(std::fs::read(&session_path).unwrap(), stale_session);
            assert_eq!(
                std::fs::read(crate::agent_registry::path()).ok(),
                registry_before
            );
            for (path, bytes) in source_paths.iter().zip(&sources_before) {
                assert_eq!(std::fs::read(path).unwrap(), *bytes);
            }
            std::fs::write(&session_path, &retained[0].2).unwrap();
            retained[0].1 = original;
            let roster = read_project_roster(first, sessions).unwrap();
            assert_eq!(
                roster.members.len(),
                3,
                "activating one project must retain rosterless live people in the others"
            );
            for (root, session, bytes) in retained.iter_mut() {
                let local_roster = read_project_roster(root, sessions).unwrap();
                let member = local_roster
                    .members
                    .iter()
                    .find(|member| member.origin_session_id.as_deref() == Some(session.id.as_str()))
                    .unwrap();
                assert_eq!(
                    member.assignment.as_ref().unwrap().session_id.as_deref(),
                    Some(session.id.as_str())
                );
                let original_id = session.agent_member_id.clone();
                assert_eq!(
                    registered_session_member_id(session).unwrap().as_ref(),
                    Some(&member.agent_member_id)
                );
                assert_eq!(
                    previous_spec_member(root, sessions, 42).as_ref(),
                    Some(&member.agent_member_id),
                    "proven legacy identities retain their source-qualified history preference"
                );
                assert_eq!(
                    adopt_project_member_session(root, sessions, session)
                        .unwrap()
                        .as_ref(),
                    Some(&member.agent_member_id)
                );
                let restored = crate::session_launch::launch_config_from_persisted_session(session);
                assert_eq!(
                restored.env_vars.get("GWT_AGENT_MEMBER_ID"),
                Some(&member.agent_member_id),
                "restoring a proven legacy Session carries its exact common person, including an absent old member ID"
            );
                assert_eq!(session.agent_member_id, original_id);
                assert_eq!(
                    std::fs::read(sessions.join(format!("{}.toml", session.id))).unwrap(),
                    *bytes
                );
            }
        });
    }

    #[test]
    fn prepared_refresh_keeps_rosterless_live_claims_and_every_observed_legacy_raw() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        with_rosterless_live_sources(|first, sessions, retained| {
            let mut paths: Vec<_> = std::iter::once(first.to_path_buf())
                .chain(retained.iter().map(|(root, _, _)| root.clone()))
                .map(|root| {
                    (
                        gwt_core::paths::project_scope_hash(&root).to_string(),
                        crate::scheduler_prefs_path_for_repo_path(&root),
                    )
                })
                .collect();
            paths.sort_by(|left, right| left.0.cmp(&right.0));
            let first_path = &paths[0].1;
            let (root, session, _) = retained
                .iter()
                .find(|(root, _, _)| {
                    gwt_core::paths::project_scope_hash(root).as_str() != paths[0].0
                })
                .unwrap();
            let key = gwt_core::paths::project_scope_hash(root).to_string();
            let path = crate::scheduler_prefs_path_for_repo_path(root);
            let original_raw = std::fs::read_to_string(&path).unwrap();
            let marker = first_path.with_extension("parent-sync-fail-once");
            std::fs::write(&marker, b"fail once").unwrap();
            let failure = gwt_core::test_support::ScopedEnvOverride::set(
                "GWT_TEST_FAIL_ISSUE_MONITOR_PREFS_PARENT_SYNC_ONCE",
                first_path,
            );
            assert!(crate::agent_registry::ensure_active_for_project(first).is_err());
            drop(failure);
            let registry_path = crate::agent_registry::path();
            let prepared: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&registry_path).unwrap()).unwrap();
            assert_eq!(prepared["phase"], "prepared");
            let source_id = session.agent_member_id.as_deref().unwrap_or(&session.id);
            let global = prepared["sources"][&key]["aliases"][source_id]
                .as_str()
                .unwrap()
                .to_string();
            let mut original_member = prepared["roster"]["members"]
                .as_array()
                .unwrap()
                .iter()
                .find(|member| member["agent_member_id"] == global)
                .unwrap()
                .clone();
            let committed_assignment = |core: &serde_json::Value| {
                let record: serde_json::Value = serde_json::from_slice(
                    &std::fs::read(crate::agent_registry::record_path(&key)).unwrap(),
                )
                .unwrap();
                let generation = if record["pending"]["transaction_id"]
                    == core["sources"][&key]["record_transaction_id"]
                {
                    &record["pending"]
                } else {
                    &record["record"]
                };
                generation["agents"]["assignments"][&global].clone()
            };
            let snapshots =
                || std::fs::read_to_string(crate::agent_registry::snapshots_path(&key)).unwrap();
            let original_assignment = committed_assignment(&prepared);
            assert_eq!(original_assignment["session_id"], session.id);
            original_member["assignment"] = original_assignment.clone();
            let mut observed_raws = vec![original_raw.clone()];
            for step in [1, 2] {
                let mut drift: serde_json::Value = serde_json::from_str(&original_raw).unwrap();
                drift["fixture_refresh_step"] = serde_json::json!(step);
                let drift = serde_json::to_string_pretty(&drift).unwrap();
                std::fs::write(&path, &drift).unwrap();
                let status = crate::agent_registry::status(Some(&key)).unwrap();
                let observed = &status.projects[0];
                let request = crate::agent_registry::RegistryReconcileRequest {
                    expected_phase: crate::agent_registry::RegistryPhase::Prepared,
                    expected_registry_revision: status.registry_revision,
                    source_key: key.clone(),
                    expected_transaction_id: observed.transaction_id.clone(),
                    expected_source_sha256: observed.observed_sha256.clone(),
                    expected_floor_sha256: Some(observed.floor_observed_sha256.clone()),
                    action: crate::agent_registry::RegistryReconcileAction::RefreshPreparedSource,
                };
                // Keep the same real Prepared migration interrupted after its
                // updated intent commits, so a second observed drift is reachable.
                std::fs::write(&marker, b"fail once").unwrap();
                let failure = gwt_core::test_support::ScopedEnvOverride::set(
                    "GWT_TEST_FAIL_ISSUE_MONITOR_PREFS_PARENT_SYNC_ONCE",
                    first_path,
                );
                assert!(crate::agent_registry::reconcile(&request).is_err());
                drop(failure);
                let bytes = std::fs::read_to_string(&registry_path).unwrap();
                let refreshed: serde_json::Value = serde_json::from_str(&bytes).unwrap();
                assert_eq!(refreshed["phase"], "prepared");
                let current = refreshed["roster"]["members"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|member| member["agent_member_id"] == global);
                assert!(
                    current.is_some(),
                    "refresh retains the currently observed live source person"
                );
                assert_eq!(committed_assignment(&refreshed), original_assignment);
                for raw in &observed_raws {
                    assert!(
                        snapshots().contains(&serde_json::to_string(raw).unwrap()),
                        "every prior observed rosterless raw remains losslessly recorded"
                    );
                }
                observed_raws.push(drift);
            }
            let mut changed_shape: serde_json::Value =
                serde_json::from_str(observed_raws.last().unwrap()).unwrap();
            changed_shape["agent_roster"] = serde_json::json!({
                "schema_version":1,"revision":7,"members":[{
                    "agent_member_id":"66666666-6666-4666-8666-666666666666",
                    "agent_id":"codex","name":"Other prospective member","enabled":true,
                    "created_at":"2026-10-01T00:00:00Z"
                }]
            });
            let unknown = serde_json::to_string_pretty(&changed_shape).unwrap();
            std::fs::write(&path, &unknown).unwrap();
            let request_for_current = || {
                let status = crate::agent_registry::status(Some(&key)).unwrap();
                let current = &status.projects[0];
                crate::agent_registry::RegistryReconcileRequest {
                    expected_phase: crate::agent_registry::RegistryPhase::Prepared,
                    expected_registry_revision: status.registry_revision,
                    source_key: key.clone(),
                    expected_transaction_id: current.transaction_id.clone(),
                    expected_source_sha256: current.observed_sha256.clone(),
                    expected_floor_sha256: Some(current.floor_observed_sha256.clone()),
                    action: crate::agent_registry::RegistryReconcileAction::RefreshPreparedSource,
                }
            };
            let before = std::fs::read(&registry_path).unwrap();
            let imports_before = std::fs::read(crate::agent_registry_import::path()).ok();
            let floor_path = path.with_extension("committed.json");
            let floor_before = std::fs::read(&floor_path).ok();
            assert!(
                crate::agent_registry::reconcile(&request_for_current()).is_err(),
                "a new roster cannot drop a currently observed live person during refresh"
            );
            assert_eq!(std::fs::read(&registry_path).unwrap(), before);
            assert_eq!(
                std::fs::read(crate::agent_registry_import::path()).ok(),
                imports_before
            );
            assert_eq!(std::fs::read(&floor_path).ok(), floor_before);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), unknown);

            // A legitimate roster addition retaining the recorded person and
            // exact assignment must reuse its already allocated common UUID.
            let mut preserved = original_member.clone();
            preserved["agent_member_id"] = serde_json::json!(source_id);
            changed_shape["agent_roster"]["members"] = serde_json::json!([preserved]);
            std::fs::write(&path, serde_json::to_vec_pretty(&changed_shape).unwrap()).unwrap();
            assert_eq!(
                crate::agent_registry::reconcile(&request_for_current())
                    .unwrap()
                    .phase,
                crate::agent_registry::RegistryPhase::Active
            );
            let final_record = snapshots();
            for raw in &observed_raws {
                assert!(final_record.contains(&serde_json::to_string(raw).unwrap()));
            }
            crate::agent_registry::ensure_active_for_project(first).unwrap();
            assert_eq!(
                read_project_roster(first, sessions).unwrap().members.len(),
                3
            );
            assert_eq!(
                registered_session_member_id(session).unwrap().as_deref(),
                Some(global.as_str())
            );
            for (_, session, original) in retained.iter() {
                assert_eq!(
                    std::fs::read(sessions.join(format!("{}.toml", session.id))).unwrap(),
                    *original
                );
            }
        });
    }

    #[test]
    fn legacy_resting_member_is_registered_without_persisting_rest() {
        let mut value = serde_json::to_value(crate::SchedulerPrefs::default()).unwrap();
        value["agent_roster"] = serde_json::json!({
            "schema_version": 1, "revision": 1,
            "members": [{"agent_member_id": "member-one", "name": "Ada", "enabled": false,
                "agent_id": "codex",
                "created_at": "2026-10-25T00:00:00Z"}]
        });
        let prefs: crate::SchedulerPrefs = serde_json::from_value(value).unwrap();
        assert_eq!(
            prefs
                .agent_roster
                .as_ref()
                .unwrap()
                .implementation_enabled_count(),
            1
        );
        let saved = serde_json::to_value(prefs).unwrap();
        assert_eq!(
            saved["agent_roster"]["members"][0]["agent_member_id"],
            "member-one"
        );
        assert_eq!(saved["agent_roster"]["members"][0]["agent_id"], "codex");
        assert!(saved["agent_roster"]["members"][0].get("enabled").is_none());
        for kind in ["rest", "activate"] {
            assert!(
                serde_json::from_value::<AgentRosterAction>(serde_json::json!({
                    "kind": kind, "member_id": "member-one",
                }))
                .is_err()
            );
        }
    }

    #[test]
    fn legacy_roster_binds_the_saved_primary_tool_without_increasing_capacity() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let prefs = crate::SchedulerPrefs {
            max_active_agents: 4,
            launch_profile: Some(
                serde_json::from_value(serde_json::json!({"agent_id":"claude", "model":"sonnet"}))
                    .unwrap(),
            ),
            ..Default::default()
        };
        crate::save_scheduler_prefs(&path, &prefs).unwrap();
        let roster = read_project_roster(&root, &gwt_core::paths::gwt_sessions_dir()).unwrap();
        let saved = crate::load_scheduler_prefs(&path).unwrap();
        let member = &serde_json::to_value(&roster).unwrap()["members"][0];
        assert_eq!(member["agent_id"], "claude");
        assert_eq!(saved.max_active_agents, 4);
        let pool = saved.launch_profile_pool();
        assert_eq!(
            pool.len(),
            4,
            "a legacy provider retains all four named slots"
        );
        assert!(pool
            .iter()
            .all(|profile| profile.model.as_deref() == Some("sonnet")));
        assert_eq!(
            serde_json::to_value(&saved.launch_profile).unwrap()["agent_member_id"],
            member["agent_member_id"]
        );
        assert_eq!(
            read_project_roster(&root, &gwt_core::paths::gwt_sessions_dir()).unwrap(),
            roster
        );
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let first = reserve_project_member_for_agent(
            &root, &sessions, "one", None, None, None, None, "claude", None,
        )
        .unwrap();
        let second = reserve_project_member_for_agent(
            &root, &sessions, "two", None, None, None, None, "claude", None,
        )
        .unwrap();
        assert_ne!(first.agent_member_id, second.agent_member_id);
        assert!(reserve_project_member_for_agent(
            &root, &sessions, "one", None, None, None, None, "codex", None
        )
        .unwrap_err()
        .contains("fixed tool"));
        release_project_member(&root, &sessions, &first.agent_member_id, "one").unwrap();
        assert!(reserve_project_member_for_agent(
            &root,
            &sessions,
            "wrong",
            None,
            None,
            None,
            Some(&first.agent_member_id),
            "codex",
            None
        )
        .unwrap_err()
        .contains("fixed tool"));
        let restored = reserve_project_member_for_agent(
            &root,
            &sessions,
            "restore",
            None,
            None,
            None,
            Some(&first.agent_member_id),
            "claude",
            None,
        )
        .unwrap();
        assert_eq!(
            restored.agent_member_id, first.agent_member_id,
            "Exact restoration keeps the same member"
        );
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            prefs.max_active_agents = 5;
            resize_shared_roster(prefs, 5).map_err(std::io::Error::other)?;
            Ok(())
        })
        .unwrap();
        let saved = crate::load_scheduler_prefs(&path).unwrap();
        let roster = saved.agent_roster.as_ref().unwrap();
        assert_eq!(roster.enabled_count(), 5);
        assert!(roster
            .members
            .iter()
            .all(|member| member.agent_id.as_deref() == Some("claude")));
        assert_eq!(
            saved.launch_profile_pool().len(),
            4,
            "bound selections never expand on resize"
        );
        // Issue #7647 AC-3: with the project's environments saved, an agent
        // registered with another tool starts with a listed one.
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            prefs.execution_environments = vec![crate::ProjectExecutionEnvironment {
                environment_id: "codex".into(),
                tool: "codex".into(),
                ..Default::default()
            }];
            Ok(())
        })
        .unwrap();
        let listed = reserve_project_member_for_agent(
            &root,
            &sessions,
            "listed",
            None,
            None,
            None,
            None,
            "codex",
            Some(&second.agent_member_id),
        );
        assert!(listed.is_err(), "a busy agent is still not taken");
        release_project_member(&root, &sessions, &second.agent_member_id, "two").unwrap();
        let listed = reserve_project_member_for_agent(
            &root,
            &sessions,
            "listed",
            None,
            None,
            None,
            None,
            "codex",
            Some(&second.agent_member_id),
        )
        .unwrap();
        assert_eq!(listed.agent_member_id, second.agent_member_id);
        assert_eq!(listed.agent_id.as_deref(), Some("claude"));
        assert!(reserve_project_member_for_agent(
            &root, &sessions, "unlisted", None, None, None, None, "grok", None
        )
        .is_err());
    }

    #[cfg(unix)]
    #[test]
    fn history_lock_releases_while_an_inherited_descriptor_remains_open() {
        let temp = tempfile::tempdir().unwrap();
        let history = temp.path().join("names.jsonl");
        let (file, _) = locked_history(&history).unwrap();
        // dup and fork share the open file description until the child execs.
        let inherited = file.0.try_clone().unwrap();
        drop(file);
        let allocation = allocate(&history, "en", &HashSet::new(), &HashSet::new());
        drop(inherited);
        assert!(allocation.is_ok(), "{allocation:?}");
    }

    #[test]
    fn localized_names_are_never_reused_and_initials_are_distributed() {
        for language in ["ja", "en"] {
            let catalog: Vec<_> = if language == "ja" { JA_NAMES } else { EN_NAMES }
                .split_whitespace()
                .collect();
            assert!(catalog.len() >= 200);
            assert_eq!(catalog.len(), catalog.iter().collect::<HashSet<_>>().len());
            let temp = tempfile::tempdir().unwrap();
            let history = temp.path().join("names.jsonl");
            let mut used = HashSet::new();
            let mut initials = std::collections::HashMap::new();
            for _ in 0..1000 {
                let name = allocate(&history, language, &HashSet::new(), &HashSet::new()).unwrap();
                assert!(
                    !name.chars().any(|ch| ch.is_ascii_digit()),
                    "numeric name: {name}"
                );
                if language == "ja" {
                    assert!(name.chars().next().unwrap() >= 'ァ', "{name}");
                } else {
                    assert!(name.starts_with(|c: char| c.is_ascii_uppercase()), "{name}");
                }
                *initials.entry(name.chars().next().unwrap()).or_insert(0) += 1;
                assert!(used.insert(name), "reused a historical identity");
            }
            assert!(*initials.values().max().unwrap() <= 150, "{initials:?}");
        }
    }

    #[test]
    fn exhausted_catalog_expands_without_reusing_legacy_names_or_active_initials() {
        for (language, catalog, active_name) in
            [("ja", JA_NAMES, "ミドリ-2"), ("en", EN_NAMES, "Flora-2")]
        {
            let temp = tempfile::tempdir().unwrap();
            let history = temp.path().join("names.jsonl");
            let mut known: HashSet<String> =
                catalog.split_whitespace().map(str::to_string).collect();
            known.insert(active_name.into());
            let active = HashSet::from([active_name.to_string()]);
            let name = allocate(&history, language, &active, &known).unwrap();
            assert!(!name.chars().any(|ch| ch.is_ascii_digit()), "{name}");
            assert!(!known.contains(&name));
            assert_ne!(initial(&name), initial(active_name));
            // A later window reopens the same history without the live window.
            assert_ne!(
                allocate(&history, language, &HashSet::new(), &known).unwrap(),
                name
            );
        }
    }

    #[test]
    fn active_initials_and_known_legacy_names_are_reserved() {
        let temp = tempfile::tempdir().unwrap();
        let history = temp.path().join("names.jsonl");
        let mut active = HashSet::new();
        let known = HashSet::from(["Unassigned".into()]);
        for _ in 0..10 {
            let name = allocate(&history, "en", &active, &known).unwrap();
            assert!(!known.contains(&name));
            assert!(!active
                .iter()
                .any(|old: &String| old.starts_with(name.chars().next().unwrap())));
            active.insert(name);
        }
        // Reopening the ledger after every allocation models separate launches.
        let name = allocate(&history, "unknown", &HashSet::new(), &HashSet::new()).unwrap();
        assert!(!active.contains(&name));
        assert!(!known.contains(&name));
    }

    #[test]
    fn busy_history_refuses_without_reusing_an_identity() {
        use fs2::FileExt;
        let temp = tempfile::tempdir().unwrap();
        let history = temp.path().join("names.jsonl");
        std::fs::write(&history, "").unwrap();
        let lock = std::fs::File::open(&history).unwrap();
        lock.lock_exclusive().unwrap();
        assert!(allocate(&history, "en", &HashSet::new(), &HashSet::new()).is_err());
    }

    // Issue #7636 AC-2 / AC-4: an uploaded avatar is a small PNG kept inline
    // in the machine-local ledger; anything else is refused so the stored
    // avatar stays as it was, and a preset or the default drops the image.
    #[test]
    fn uploaded_avatar_accepts_only_a_small_png_and_presets_drop_it() {
        use base64::Engine as _;
        let encode = |bytes: &[u8]| {
            format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            )
        };
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(&[0; 32]);
        let upload = |image: Option<String>| AgentAvatar {
            kind: AgentAvatarKind::Upload,
            preset_id: None,
            image,
            ..Default::default()
        };
        let accepted = upload(Some(encode(&png))).validated().unwrap();
        assert_eq!(accepted.image, Some(encode(&png)));

        let mut oversized = png.clone();
        oversized.resize(AVATAR_IMAGE_MAX_BYTES + 1, 0);
        for refused in [
            None,
            Some(encode(b"GIF89a not a png")),
            Some(encode(&oversized)),
            Some(format!("data:image/jpeg;base64,{}", &encode(&png)[22..])),
            Some("data:image/png;base64,!!!".to_string()),
            Some("https://example.com/avatar.png".to_string()),
        ] {
            let error = upload(refused).validated().unwrap_err();
            assert!(error.contains("avatar"), "{error}");
        }

        let preset = AgentAvatar {
            kind: AgentAvatarKind::Preset,
            preset_id: Some("fox".into()),
            image: Some(encode(&png)),
            ..Default::default()
        };
        assert_eq!(preset.validated().unwrap().image, None);
        let default = AgentAvatar {
            image: Some(encode(&png)),
            ..AgentAvatar::default()
        };
        assert!(default.validated().unwrap().is_unset());
    }
}
