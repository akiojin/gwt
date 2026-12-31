//! `ProcessLine` — a single stdout / stderr line emitted by an external process.

use crate::timestamp::UtcTimestamp;
use serde::{Deserialize, Serialize};

use super::kind::ProcessKind;

/// Which stdio stream produced the line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessStream {
    #[serde(rename = "stdout")]
    Stdout,
    #[serde(rename = "stderr")]
    Stderr,
}

impl ProcessStream {
    pub fn as_str(self) -> &'static str {
        match self {
            ProcessStream::Stdout => "stdout",
            ProcessStream::Stderr => "stderr",
        }
    }
}

/// What a line is to the command that it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProcessLinePart {
    /// The command line, before anything it printed.
    Command,
    #[default]
    Output,
    /// How it ended. No exit code means that gwt did not learn one.
    End {
        exit_code: Option<i32>,
        duration_ms: u64,
    },
    /// What gwt says about its own work. It belongs to no command.
    Note,
}

/// One redacted stdout / stderr line plus enough metadata to filter and
/// render it in the Logs window's Process facet.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessLine {
    /// Logical category of the spawning process.
    pub kind: ProcessKind,
    /// Per-spawn correlation id. Lets the UI group lines that came from
    /// the same `spawn_logged` call across kinds.
    pub spawn_id: u64,
    /// Which stdio stream produced the line.
    pub stream: ProcessStream,
    /// The redacted line text. Trailing line separators are stripped
    /// before redaction. Carriage-return progress lines (`docker pull`,
    /// `git clone`) are split into one line per CR by the spawn loop.
    pub message: String,
    /// Local time at which `spawn_logged` observed the line.
    pub timestamp: UtcTimestamp,
    /// The operation the line was produced for, see [`ProcessConsoleScope`].
    #[serde(skip)]
    pub scope: Option<ProcessConsoleScope>,
    #[serde(skip)]
    pub part: ProcessLinePart,
    /// The place in the order of the whole hub, counted from 1. The hub sets
    /// it, so a reader can ask for what came after the last line it has.
    #[serde(skip)]
    pub seq: u64,
}

/// Names one operation whose processes someone wants to follow on the shared
/// hub, such as the preparation of one launch. `spawn_id` cannot serve: it is
/// known only once a process runs, and the Docker client counts its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProcessConsoleScope(u64);

thread_local! {
    static SCOPE: std::cell::Cell<Option<ProcessConsoleScope>> =
        const { std::cell::Cell::new(None) };
}

impl ProcessConsoleScope {
    pub fn unique() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }

    /// The scope this thread's lines belong to.
    pub fn current() -> Option<Self> {
        SCOPE.with(std::cell::Cell::get)
    }

    /// Give this thread's lines to `scope` until the guard is dropped.
    pub fn enter(scope: Option<Self>) -> ProcessConsoleScopeGuard {
        ProcessConsoleScopeGuard {
            previous: SCOPE.with(|current| current.replace(scope)),
            _this_thread: std::marker::PhantomData,
        }
    }
}

pub struct ProcessConsoleScopeGuard {
    previous: Option<ProcessConsoleScope>,
    _this_thread: std::marker::PhantomData<*const ()>,
}

impl Drop for ProcessConsoleScopeGuard {
    fn drop(&mut self) {
        SCOPE.with(|current| current.set(self.previous));
    }
}

impl ProcessLine {
    pub fn new(
        kind: ProcessKind,
        spawn_id: u64,
        stream: ProcessStream,
        message: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            spawn_id,
            stream,
            message: message.into(),
            timestamp: UtcTimestamp::now(),
            scope: ProcessConsoleScope::current(),
            part: ProcessLinePart::Output,
            seq: 0,
        }
    }

    pub fn with_part(mut self, part: ProcessLinePart) -> Self {
        self.part = part;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_stream_roundtrip_via_serde() {
        assert_eq!(
            serde_json::to_string(&ProcessStream::Stdout).unwrap(),
            "\"stdout\""
        );
        let parsed: ProcessStream = serde_json::from_str("\"stderr\"").unwrap();
        assert_eq!(parsed, ProcessStream::Stderr);
    }

    #[test]
    fn process_line_carries_kind_and_text() {
        let line = ProcessLine::new(
            ProcessKind::Gh,
            42,
            ProcessStream::Stdout,
            "PR #123 created",
        );
        assert_eq!(line.kind, ProcessKind::Gh);
        assert_eq!(line.spawn_id, 42);
        assert_eq!(line.stream, ProcessStream::Stdout);
        assert_eq!(line.message, "PR #123 created");
    }

    #[test]
    fn process_line_roundtrip_through_json() {
        let line = ProcessLine::new(
            ProcessKind::Docker,
            7,
            ProcessStream::Stderr,
            "Pulling fs layer",
        );
        let json = serde_json::to_string(&line).unwrap();
        assert!(json.contains("\"docker\""));
        assert!(json.contains("\"stderr\""));
        let back: ProcessLine = serde_json::from_str(&json).unwrap();
        assert_eq!(back.kind, ProcessKind::Docker);
        assert_eq!(back.stream, ProcessStream::Stderr);
        assert_eq!(back.message, "Pulling fs layer");
    }
}
