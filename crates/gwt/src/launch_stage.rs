//! How far a launch has come between pressing start and the agent's first
//! output (SPEC launch-flow-responsiveness AC-068, docker-devcontainer-ui
//! FR-014).

use serde::{Deserialize, Serialize};

/// The steps in the order a launch takes them. Docker steps are left out of a
/// Host launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchStage {
    /// Accepted; the project's owner has not begun yet.
    Queued,
    Worktree,
    DockerCheck,
    DockerImage,
    DockerService,
    Configuration,
    AgentStart,
}

impl LaunchStage {
    /// The line shown in a window that has no terminal output yet.
    pub fn message(self) -> &'static str {
        match self {
            Self::Queued => "Launching...",
            Self::Worktree => "Preparing worktree...",
            Self::DockerCheck => "Checking Docker...",
            Self::DockerImage => "Preparing the container image...",
            Self::DockerService => "Starting Docker service...",
            Self::Configuration => "Configuring work...",
            Self::AgentStart => "Starting the agent...",
        }
    }

    /// The step a line of `docker compose up` output belongs to.
    pub fn from_compose_line(line: &str) -> Option<Self> {
        let line = line.trim_start();
        if line.starts_with("Container ") {
            Some(Self::DockerService)
        } else if line.starts_with('#')
            || line
                .split_whitespace()
                .any(|word| matches!(word, "Pulling" | "Building"))
        {
            Some(Self::DockerImage)
        } else {
            None
        }
    }
}

fn now_ms() -> u64 {
    u64::try_from(gwt_core::timestamp::UtcTimestamp::now().timestamp_millis()).unwrap_or_default()
}

/// One launch that has no running agent yet, or that never got one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WindowLaunchView {
    pub window_id: String,
    pub stage: LaunchStage,
    pub started_at_ms: u64,
    pub stage_started_at_ms: u64,
    /// Why the launch ended at this stage. Absent while it goes on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

impl WindowLaunchView {
    pub fn new(window_id: String) -> Self {
        let now = now_ms();
        Self {
            window_id,
            stage: LaunchStage::Queued,
            started_at_ms: now,
            stage_started_at_ms: now,
            failure: None,
        }
    }

    /// Enter a later stage. A late report of an earlier one changes nothing.
    pub fn enter(&mut self, stage: LaunchStage) {
        if stage > self.stage {
            self.stage = stage;
            self.stage_started_at_ms = now_ms();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compose_output_tells_the_image_from_the_service() {
        for (line, stage) in [
            (" Image postgres:16 Pulling", Some(LaunchStage::DockerImage)),
            (" Image app Building", Some(LaunchStage::DockerImage)),
            (
                "#1 [internal] load build definition",
                Some(LaunchStage::DockerImage),
            ),
            (
                " Container app-1 Creating",
                Some(LaunchStage::DockerService),
            ),
            (" Network app_default Created", None),
            ("", None),
        ] {
            assert_eq!(LaunchStage::from_compose_line(line), stage, "{line}");
        }
    }

    #[test]
    fn a_launch_only_moves_forward() {
        let mut launch = WindowLaunchView::new("window".into());
        launch.enter(LaunchStage::Configuration);
        launch.enter(LaunchStage::Worktree);
        assert_eq!(launch.stage, LaunchStage::Configuration);
    }
}
