//! SPEC-2014 FR-139..142 — mirror Docker launch preparation output into the
//! launching agent window's terminal.
//!
//! Docker-runtime launches run preflight probes, `docker compose ps` /
//! `up -d` (including image builds), and exec probes before the PTY starts.
//! Those lines already reach the Process Console hub (Console docker tab /
//! Logs Process facet, SPEC-2809); this mirror additionally forwards the
//! docker-kind lines to the agent terminal so a long image build is visible
//! in the terminal itself instead of leaving it silent until PTY handoff.
//!
//! The hub is global. The launch enters its own [`ProcessConsoleScope`], and
//! only lines of that scope are mirrored, so a second Docker launch that
//! prepares at the same time keeps its output in its own window.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::thread;
use std::time::Duration;

use gwt_core::process_console::{ProcessConsoleHub, ProcessConsoleScope, ProcessKind};
use tokio::sync::broadcast::error::TryRecvError;

const DRAIN_INTERVAL: Duration = Duration::from_millis(50);

/// Guard that mirrors docker-kind Process Console lines into a sink while a
/// Docker launch is preparing. Dropping the guard performs one final drain
/// so lines emitted just before completion are not lost.
pub struct DockerLaunchOutputMirror {
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl DockerLaunchOutputMirror {
    pub fn start_with_hub(
        hub: ProcessConsoleHub,
        scope: ProcessConsoleScope,
        sink: impl Fn(Vec<u8>) + Send + 'static,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let mut receiver = hub.subscribe();
        let handle = thread::spawn(move || loop {
            // Read the stop flag before draining so one final drain runs
            // after stop is requested, flushing lines pushed right before
            // the launch preparation finished.
            let stopping = stop_flag.load(Ordering::Relaxed);
            let mut chunk: Vec<u8> = Vec::new();
            loop {
                match receiver.try_recv() {
                    Ok(line) => {
                        if line.kind == ProcessKind::Docker && line.scope == Some(scope) {
                            chunk.extend_from_slice(line.message.as_bytes());
                            chunk.extend_from_slice(b"\r\n");
                        }
                    }
                    Err(TryRecvError::Lagged(_)) => continue,
                    Err(TryRecvError::Empty) | Err(TryRecvError::Closed) => break,
                }
            }
            if !chunk.is_empty() {
                sink(chunk);
            }
            if stopping {
                break;
            }
            thread::sleep(DRAIN_INTERVAL);
        });
        Self {
            stop,
            handle: Some(handle),
        }
    }

    fn finish(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for DockerLaunchOutputMirror {
    fn drop(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use gwt_core::process_console::{ProcessLine, ProcessStream};

    use std::sync::Arc;

    use gwt_core::process_console::{ProcessConsoleHub, ProcessConsoleScope, ProcessKind};

    use super::DockerLaunchOutputMirror;

    type CollectedBytes = Arc<Mutex<Vec<u8>>>;

    fn collected_sink() -> (CollectedBytes, impl Fn(Vec<u8>) + Send + 'static) {
        let collected = Arc::new(Mutex::new(Vec::new()));
        let writer = Arc::clone(&collected);
        (collected, move |data: Vec<u8>| {
            writer.lock().unwrap().extend_from_slice(&data);
        })
    }

    #[test]
    fn mirrors_docker_lines_to_sink_with_crlf_and_skips_other_kinds() {
        let hub = ProcessConsoleHub::with_capacity(64);
        let (collected, sink) = collected_sink();
        let scope = ProcessConsoleScope::unique();
        let _scope = ProcessConsoleScope::enter(Some(scope));
        let mirror = DockerLaunchOutputMirror::start_with_hub(hub.clone(), scope, sink);

        hub.push(ProcessLine::new(
            ProcessKind::Docker,
            1,
            ProcessStream::Stderr,
            "#5 [app 1/3] FROM docker.io/library/ubuntu",
        ));
        hub.push(ProcessLine::new(
            ProcessKind::Gh,
            2,
            ProcessStream::Stdout,
            "gh noise line",
        ));
        drop(mirror);

        let output = String::from_utf8(collected.lock().unwrap().clone()).expect("utf8");
        assert!(
            output.contains("#5 [app 1/3] FROM docker.io/library/ubuntu\r\n"),
            "docker line missing: {output:?}"
        );
        assert!(
            !output.contains("gh noise line"),
            "non-docker line leaked: {output:?}"
        );
    }

    /// Two seats that prepare Docker at the same time share the hub.
    #[test]
    fn a_second_launch_keeps_its_output_out_of_the_first() {
        let hub = ProcessConsoleHub::with_capacity(64);
        let line = |message: &str| {
            ProcessLine::new(ProcessKind::Docker, 1, ProcessStream::Stdout, message)
        };
        let (first, first_sink) = collected_sink();
        let (second, second_sink) = collected_sink();
        let scopes = [ProcessConsoleScope::unique(), ProcessConsoleScope::unique()];
        let mirrors = (
            DockerLaunchOutputMirror::start_with_hub(hub.clone(), scopes[0], first_sink),
            DockerLaunchOutputMirror::start_with_hub(hub.clone(), scopes[1], second_sink),
        );
        for (scope, message) in scopes.into_iter().zip(["build one", "build two"]) {
            let _scope = ProcessConsoleScope::enter(Some(scope));
            hub.push(line(message));
        }
        hub.push(line("nobody's"));
        drop(mirrors);

        assert_eq!(*first.lock().unwrap(), b"build one\r\n");
        assert_eq!(*second.lock().unwrap(), b"build two\r\n");
    }

    #[test]
    fn drains_pending_lines_on_immediate_stop() {
        let hub = ProcessConsoleHub::with_capacity(64);
        let (collected, sink) = collected_sink();
        let scope = ProcessConsoleScope::unique();
        let _scope = ProcessConsoleScope::enter(Some(scope));
        let mirror = DockerLaunchOutputMirror::start_with_hub(hub.clone(), scope, sink);

        for index in 0..10 {
            hub.push(ProcessLine::new(
                ProcessKind::Docker,
                1,
                ProcessStream::Stdout,
                format!("build step {index}"),
            ));
        }
        drop(mirror);

        let output = String::from_utf8(collected.lock().unwrap().clone()).expect("utf8");
        for index in 0..10 {
            assert!(
                output.contains(&format!("build step {index}\r\n")),
                "missing line {index}: {output:?}"
            );
        }
    }
}
