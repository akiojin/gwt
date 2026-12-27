//! Structured logging foundation (SPEC-6 Phase 5).
//!
//! Provides the single initialization entry point `init()` that wires a
//! `tracing-subscriber` Registry with:
//!
//! 1. A reloadable `EnvFilter` (level control via `reload::Handle`)
//! 2. A JSONL formatting layer routing each event to the machine sink or its
//!    registered project store via one lazy non-blocking, daily-rolling
//!    appender per store (`tracing_appender`)
//! 3. A UI forwarder layer that sends `LogEvent`s to an
//!    `UnboundedSender<LogEvent>` so that TUI surfaces (toasts, error
//!    modal) can react to `Info`/`Warn`/`Error` events without
//!    parsing the log file.
//!
//! The file is the single source of truth for the Logs tab. The UI
//! forwarder channel is only used to drive ephemeral surfaces that
//! must react within one UI tick.
//!
//! See GitHub Issue #1924 (SPEC-6) spec/plan sections, Phase 5
//! for the architectural background.

mod batch;
pub mod config;
pub mod console_tee;
pub mod event;
pub mod fmt_layer;
pub mod housekeep;
pub mod init;
mod panic_record;
pub mod reader;
pub mod ui_forwarder;
pub mod writer;

pub use config::{LogLevel, LoggingConfig};
pub use event::LogEvent;
pub use housekeep::{housekeep, HousekeepReport};
pub use init::{apply_log_level_to_handle, init, LoggingHandles, ReloadHandle};
pub use reader::{read_log_file, read_log_file_tail, LogFileEntry, ReadDiagnostics, ReadOutcome};
pub use writer::{
    current_log_file, log_file_for_date, log_losses, with_established_log, LogLosses,
    ProjectLogRouter, ProjectLogScope, LOG_FILE_BASENAME,
};

/// Target of the detailed records of Developer Mode in the canonical log.
pub const DEVELOPER_LOG_TARGET: &str = "gwt_developer";

// SPEC-1924 Update 2026-05-20: re-export ProcessConsoleHub family so
// downstream crates can access them through `gwt_core::logging::...`
// alongside the existing `LoggingHandles.process_console_hub` field.
pub use crate::process_console::{
    spawn_logged, spawn_logged_blocking, ProcessConsoleHub, ProcessKind, ProcessLine,
    ProcessStream, SpawnOptions, SpawnOutput, DEFAULT_RING_CAPACITY,
};
