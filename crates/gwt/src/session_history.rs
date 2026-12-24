//! What a screen shows for one saved agent Session: who it was, what was
//! said, what its terminal showed last, and whether a person can go on.

use serde::Serialize;

use crate::pm_conversation::HomeConversationPage;

#[derive(Debug, Clone, Serialize)]
pub struct SessionRecordView {
    /// The name gwt gave this agent, when it had one.
    pub agent_name: Option<String>,
    pub display_name: String,
    pub provider: String,
    pub issue_number: Option<u64>,
    pub branch: String,
    /// The recorded status. `running` says whether a window is live now.
    pub status: String,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub running: bool,
    pub continuation: SessionContinuationView,
}

/// Whether text written here can go on from this Session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionContinuationView {
    pub available: bool,
    /// The agent reads its earlier conversation. When false and available, a
    /// new conversation starts from the recorded state of the same work.
    pub keeps_conversation: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<SessionContinuationRefusal>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionContinuationRefusal {
    /// The agent is running. Text goes to its pane, not to a restart.
    Running,
    /// The Project Manager has its own conversation and its own controls.
    ProjectManager,
    /// The tool recorded no conversation, and no Issue describes the work.
    NoConversation,
    /// Neither the worktree nor its branch exists any more.
    PlaceMissing,
}

impl SessionContinuationRefusal {
    pub fn message(self) -> &'static str {
        match self {
            Self::Running => "This agent is running. Send the text to it directly.",
            Self::ProjectManager => "Write to the Project Manager in its own conversation.",
            Self::NoConversation => {
                "No saved conversation is available for this agent. Start new work instead."
            }
            Self::PlaceMissing => {
                "The worktree and the branch of this agent no longer exist. Start new work instead."
            }
        }
    }
}

impl SessionContinuationView {
    /// `place_exists` is asked last, because answering it may run Git.
    pub fn new(
        session: &gwt_agent::Session,
        running: bool,
        place_exists: impl FnOnce() -> bool,
    ) -> Self {
        let keeps_conversation = session.exact_resume_session_id().is_some();
        let unavailable = if running {
            Some(SessionContinuationRefusal::Running)
        } else if crate::pm_registry::is_canonical_pm_worktree(&session.worktree_path) {
            Some(SessionContinuationRefusal::ProjectManager)
        } else if !keeps_conversation && session.linked_issue_number.is_none() {
            Some(SessionContinuationRefusal::NoConversation)
        } else if !place_exists() {
            Some(SessionContinuationRefusal::PlaceMissing)
        } else {
            None
        };
        Self {
            available: unavailable.is_none(),
            keeps_conversation,
            unavailable,
        }
    }
}

impl SessionRecordView {
    pub fn new(
        session: &gwt_agent::Session,
        running: bool,
        place_exists: impl FnOnce() -> bool,
    ) -> Self {
        use gwt_agent::AgentStatus;
        let ended = matches!(
            session.status,
            AgentStatus::Stopped | AgentStatus::Interrupted
        ) && !running;
        Self {
            agent_name: session.agent_name.clone(),
            display_name: session.display_name.clone(),
            provider: session.agent_id.command().to_owned(),
            issue_number: session.linked_issue_number,
            branch: session.branch.clone(),
            status: match session.status {
                AgentStatus::Unknown => "unknown",
                AgentStatus::Running => "running",
                AgentStatus::Idle => "idle",
                AgentStatus::WaitingInput => "waiting",
                AgentStatus::Stopped => "stopped",
                AgentStatus::Interrupted => "interrupted",
            }
            .to_owned(),
            started_at: session.created_at.to_rfc3339(),
            ended_at: ended.then(|| {
                session
                    .last_exited_at
                    .unwrap_or(session.updated_at)
                    .to_rfc3339()
            }),
            running,
            continuation: SessionContinuationView::new(session, running, place_exists),
        }
    }
}

/// Answer to a request to read one saved Session.
#[derive(Debug, Clone, Serialize)]
pub struct SessionHistoryView {
    pub record: SessionRecordView,
    /// The newest page, and the page before the requested message.
    pub conversation: HomeConversationPage,
    /// Terminal bytes of the last screen and its scrollback, only on request
    /// and only when the ended agent left some.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_base64: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionContinueOutcome {
    /// The same agent is starting and reads the text first.
    Started,
    /// The linked work is being continued. `continue_work_outcome` with the
    /// same operation id says how it ended.
    Continuing,
    /// Nothing was started and the text went nowhere.
    Refused,
}
