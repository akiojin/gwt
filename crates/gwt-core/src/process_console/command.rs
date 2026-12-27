//! One command on the hub: its number, the line that opens it and the line that
//! closes it.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use super::hub::ProcessConsoleHub;
use super::kind::ProcessKind;
use super::line::{ProcessLine, ProcessLinePart, ProcessStream};

/// The number of a new command. Everyone who puts commands on the hub takes it
/// from here: with a count of its own, two commands that run at the same time
/// could carry the same number, and a reader could not tell their lines apart.
pub fn next_spawn_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// A command that a reader of the hub sees as running. Dropped before
/// [`end`](Self::end), as every early return does, it ends without an exit code.
pub struct RunningCommand {
    hub: ProcessConsoleHub,
    kind: ProcessKind,
    spawn_id: u64,
    label: String,
    started_at: Instant,
    ended: bool,
}

impl RunningCommand {
    /// Show `$ <label>` as the first line of a new command.
    pub fn start(
        hub: &ProcessConsoleHub,
        kind: ProcessKind,
        label: impl Into<String>,
        current_dir: Option<&Path>,
    ) -> Self {
        let (spawn_id, label) = (next_spawn_id(), label.into());
        push_start(hub, kind, spawn_id, &label, current_dir);
        Self {
            hub: hub.clone(),
            kind,
            spawn_id,
            label,
            started_at: Instant::now(),
            ended: false,
        }
    }

    pub fn spawn_id(&self) -> u64 {
        self.spawn_id
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    /// Say something about the command among the lines it printed.
    pub fn say(&self, text: &str) {
        let text = super::redact_line(&super::strip_ansi(text));
        let line = ProcessLine::new(self.kind, self.spawn_id, ProcessStream::Stderr, text);
        self.hub.push(line);
    }

    /// Returns how long it ran, in milliseconds.
    pub fn end(mut self, exit_code: Option<i32>) -> u64 {
        self.close(exit_code)
    }

    fn close(&mut self, exit_code: Option<i32>) -> u64 {
        self.ended = true;
        let duration_ms = self.started_at.elapsed().as_millis() as u64;
        push_end(
            &self.hub,
            self.kind,
            self.spawn_id,
            &self.label,
            exit_code,
            duration_ms,
        );
        duration_ms
    }
}

impl Drop for RunningCommand {
    fn drop(&mut self) {
        if !self.ended {
            self.close(None);
        }
    }
}

pub(super) fn push_start(
    hub: &ProcessConsoleHub,
    kind: ProcessKind,
    spawn_id: u64,
    label: &str,
    current_dir: Option<&Path>,
) {
    let banner = match current_dir {
        Some(dir) => format!("$ {label} (cwd={})", dir.display()),
        None => format!("$ {label}"),
    };
    hub.push(
        ProcessLine::new(kind, spawn_id, ProcessStream::Stdout, banner)
            .with_part(ProcessLinePart::Command),
    );
}

pub(super) fn push_end(
    hub: &ProcessConsoleHub,
    kind: ProcessKind,
    spawn_id: u64,
    label: &str,
    exit_code: Option<i32>,
    duration_ms: u64,
) {
    if kind == ProcessKind::Git {
        crate::process::notify_git_command_finished(label, duration_ms);
    }
    let exit = exit_code.map_or_else(|| "?".to_string(), |code| code.to_string());
    hub.push(
        ProcessLine::new(
            kind,
            spawn_id,
            ProcessStream::Stdout,
            format!("→ exit={exit} ({duration_ms}ms)"),
        )
        .with_part(ProcessLinePart::End {
            exit_code,
            duration_ms,
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_ends_once_also_when_nobody_ends_it() {
        let hub = ProcessConsoleHub::new();
        let first = RunningCommand::start(&hub, ProcessKind::Docker, "docker ps", None);
        let second = RunningCommand::start(&hub, ProcessKind::Docker, "docker ps", None);
        assert_ne!(first.spawn_id(), second.spawn_id());
        let numbers = [first.spawn_id(), second.spawn_id()];
        first.say("Authorization: Bearer hunter2");
        first.end(Some(3));
        drop(second);

        let lines = hub.snapshot_kind(ProcessKind::Docker);
        assert!(!lines.iter().any(|line| line.message.contains("hunter2")));
        let ends = lines.iter().filter_map(|line| match line.part {
            ProcessLinePart::End { exit_code, .. } => Some((line.spawn_id, exit_code)),
            _ => None,
        });
        assert_eq!(
            ends.collect::<Vec<_>>(),
            [(numbers[0], Some(3)), (numbers[1], None)]
        );
    }
}
