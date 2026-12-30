//! Startup and periodic namespace GC shared by GUI and daemon lifetimes.

use std::{
    io,
    path::PathBuf,
    sync::mpsc,
    time::{Duration, SystemTime},
};

/// Dropping the sender wakes the worker's periodic wait and ends its lifetime.
pub struct RuntimeNamespaceGcTask {
    _stop: mpsc::Sender<()>,
}

impl RuntimeNamespaceGcTask {
    pub fn start(sessions_dir: PathBuf) -> io::Result<Self> {
        use gwt_agent::runtime_gc::RUNTIME_NAMESPACE_GC_INTERVAL as INTERVAL;
        Self::start_with(INTERVAL, move || {
            match gwt_agent::runtime_gc::collect_stale_runtime_namespaces_in_turn(
                &sessions_dir,
                SystemTime::now(),
                gwt_agent::runtime_gc::RUNTIME_NAMESPACE_MIN_AGE,
                // Below the interval, so that the next one to wake up looks.
                INTERVAL - INTERVAL / 6,
                crate::process::host_process_liveness,
            ) {
                Ok(None) => {}
                Ok(Some(report)) => tracing::info!(target: "gwt::runtime_gc",
                        reclaimed = report.reclaimed, retained = report.retained,
                        reasons = ?report.reasons, "runtime namespace GC"),
                Err(error) => {
                    // A sibling GUI/daemon may already be collecting this root.
                    if gc_lock_is_contended(&error) {
                        tracing::debug!("runtime namespace GC already running");
                    } else {
                        tracing::warn!(%error, "runtime namespace GC retained uninspectable state");
                    }
                }
            }
        })
    }

    fn start_with(
        interval: Duration,
        mut collect: impl FnMut() + Send + 'static,
    ) -> io::Result<Self> {
        let (stop, wait) = mpsc::channel();
        std::thread::Builder::new()
            .name("runtime-namespace-gc".into())
            .spawn(move || loop {
                collect();
                match wait.recv_timeout(interval) {
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            })?;
        Ok(Self { _stop: stop })
    }
}

/// Recognize a sibling collector's lock on every supported platform.
fn gc_lock_is_contended(error: &io::Error) -> bool {
    gwt_core::operation_deadline::is_lock_contended(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespace_gc_recognizes_native_lock_contention() {
        use fs2::FileExt;

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(".runtime-gc.lock");
        let held = std::fs::File::create(&path).unwrap();
        FileExt::lock_exclusive(&held).unwrap();
        let probe = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let error = FileExt::try_lock_exclusive(&probe).unwrap_err();

        assert!(
            gc_lock_is_contended(&error),
            "a sibling collector's lock must not be reported as uninspectable: {error}"
        );
    }

    #[test]
    fn namespace_gc_runs_at_startup_periodically_and_stops_with_owner() {
        let (observed, events) = mpsc::channel();
        let (release, proceed) = mpsc::channel();
        let task = RuntimeNamespaceGcTask::start_with(Duration::from_secs(1), move || {
            observed.send(()).unwrap();
            proceed.recv().unwrap();
        })
        .unwrap();
        gwt_core::test_support::recv_event(&events, "startup collection");
        release.send(()).unwrap();
        gwt_core::test_support::recv_event(&events, "periodic collection");
        drop(task);
        release.send(()).unwrap();
        // A worker that outlives its owner reports another collection here;
        // a stopped one drops the sender.
        assert!(
            events.recv().is_err(),
            "the worker must stop with its owner instead of collecting again"
        );
    }
}
