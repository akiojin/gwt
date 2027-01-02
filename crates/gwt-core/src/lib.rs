//! gwt-core: Thin foundational crate for the gwt ecosystem.
//!
//! Provides shared error types, filesystem path utilities, and process
//! execution helpers. No business logic lives here — domain crates
//! (gwt-git, gwt-agent, etc.) build on top of these primitives.

pub mod atomic_file;
pub mod board_escalation;
pub mod board_remote_roots;
pub mod boost;
pub mod concern;
pub mod config;
pub mod coordination;
pub mod daemon;
pub mod daemon_pipe_name;
/// Environment reads that honour thread-local test overrides (SPEC #4072 FR-001).
pub use gwt_config::env;
pub mod deadline_budget;
pub mod decision_queue;
pub mod error;
pub mod error_ledger;
pub mod fd_limit;
pub mod feedback;
pub mod file_version;
pub mod freed_memory;
pub mod github_budget;
pub mod github_conditional;
pub mod github_identity;
pub mod github_quota;
pub mod github_sign_in;
pub mod hidden_text;
pub mod index;
pub mod index_coordinator;
pub mod logging;
pub mod migration;
#[cfg(windows)]
pub mod named_pipe;
pub mod named_thread;
pub mod operation_deadline;
pub mod pane_health;
pub mod paths;
pub mod per_key;
pub mod pm_audit;
pub mod pm_authorization;
pub mod pm_change;
pub mod pm_peer;
pub mod pm_report;
pub mod pm_request_tasks;
pub mod pm_status;
pub mod process;
pub mod process_console;
pub mod process_executor;
pub mod process_tree;
pub mod project_execution_policy;
pub mod project_memory;
pub mod public_identity;
pub mod recovery;
mod release_contract;
pub mod release_notes;
pub mod repo_hash;
pub mod retained_branch;
pub mod runtime;
pub mod sharing;
pub mod skill_state;
pub mod stuck_reason;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod timestamp;
mod torn_tail;
pub mod update;
pub mod usage;
pub mod user_instruction;
pub mod user_rule;
pub mod verification_priority;
pub mod work_events_intake;
pub mod work_history;
pub mod workspace_projection;
pub mod workspace_projection_migration;
pub mod worktree_hash;

pub use error::{
    GwtError, JsonDecodeKind, Result, WorkspaceStateLoadError, WorkspaceStateLoadErrorKind,
};

#[cfg(test)]
mod canonical_naming_tests {
    //! SPEC-2359 US-66 (user decision 2026-06-12): `WorkspaceProjection` in
    //! the `workspace_projection` module is the canonical current-state type
    //! (the Workspace is the branch-level place). The per-launch record
    //! family keeps its Work-era aliases until the terminology settles.

    #[test]
    fn workspace_projection_is_canonical() {
        let projection = crate::workspace_projection::WorkspaceProjection::default_for_project(
            std::path::Path::new("/tmp/repo"),
        );
        let _ = projection;
    }
}
