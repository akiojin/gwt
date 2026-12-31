//! Opt-in thread-local observations. Queued bootstrap tasks are drained by
//! their test thread, so unrelated launches cannot contaminate the trace.
use std::path::{Path, PathBuf};

type Calls = Vec<(&'static str, PathBuf)>;
thread_local! {
    static CALLS: std::cell::RefCell<Option<Calls>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn record(kind: &'static str, path: &Path) {
    CALLS.with_borrow_mut(|calls| {
        if let Some(calls) = calls {
            // A file observed before its first write has no canonical path
            // yet. Its parent already exists when generation starts.
            let normalized = dunce::canonicalize(path)
                .ok()
                .or_else(|| {
                    Some(
                        dunce::canonicalize(path.parent()?)
                            .ok()?
                            .join(path.file_name()?),
                    )
                })
                .unwrap_or_else(|| path.into());
            calls.push((kind, normalized));
        }
    });
}

pub fn observe<T>(operation: impl FnOnce() -> T) -> (T, Calls) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            CALLS.take();
        }
    }
    assert!(CALLS.replace(Some(vec![])).is_none());
    let _reset = Reset;
    (operation(), CALLS.take().unwrap())
}
