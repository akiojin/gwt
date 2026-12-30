//! Thread-local environment overrides shared by every gwt crate (SPEC #4072).
//!
//! Environment variables are process-global: a test that rewrites one with
//! `std::env::set_var` is observed by every sibling test running in the same
//! binary, and by production readers racing with it (#3983, #4060). Tests pin
//! a value for the current thread with [`ScopedEnvOverride`] instead, and
//! production code reads through [`var_os`] / [`var`], which consult that
//! override before the process environment.
//!
//! One keyed mechanism backs every variable, so a new variable never needs
//! its own `thread_local!` or guard type. Production never installs an
//! override except where a caller pins a value for its own synchronous work
//! (for example hook materialization), so reads behave exactly like
//! `std::env::var_os` otherwise. The one exception is a test process, which
//! does not inherit the launching agent window's markers
//! (`GWT_AUTONOMOUS_EXECUTION` and `GWT_PM_SCRATCH_DIR`).

use std::{cell::RefCell, collections::HashMap, env::VarError, ffi::OsString, marker::PhantomData};

thread_local! {
    /// `key -> Some(value)` pins a value; `key -> None` hides the variable.
    static OVERRIDES: RefCell<HashMap<String, Option<OsString>>> =
        RefCell::new(HashMap::new());
}

/// Variables gwt sets on every agent window it launches to say what kind of
/// window it is. A test run started from such a window inherits them, but
/// they describe the window, not the code under test.
const AGENT_WINDOW_MARKERS: [&str; 2] = ["GWT_AUTONOMOUS_EXECUTION", "GWT_PM_SCRATCH_DIR"];

/// Whether the process value of `key` is withheld: in a test process the
/// agent window markers reach a reader only through an override (SPEC #4072
/// AC-9). CI never sets them, so a test that depended on the launching window
/// would fail only inside one.
fn withheld_from_tests(key: &str) -> bool {
    let key = identity(key);
    AGENT_WINDOW_MARKERS
        .iter()
        .any(|marker| identity(marker) == key)
        && crate::home::is_test_process()
}

/// The process environment as a reader may see it.
fn process_vars_os() -> impl Iterator<Item = (OsString, OsString)> {
    std::env::vars_os().filter(|(key, _)| !key.to_str().is_some_and(withheld_from_tests))
}

/// The identity a key has in the process environment: Windows resolves names
/// case-insensitively, other platforms exactly.
fn identity(key: &str) -> String {
    if cfg!(windows) {
        key.to_ascii_uppercase()
    } else {
        key.to_string()
    }
}

/// The current thread's override for `key`: `Some(Some(value))` when pinned,
/// `Some(None)` when hidden, `None` when the process environment applies.
pub fn override_for(key: &str) -> Option<Option<OsString>> {
    OVERRIDES.with(|overrides| overrides.borrow().get(&identity(key)).cloned())
}

/// `std::env::var_os` that honours the current thread's override.
pub fn var_os(key: &str) -> Option<OsString> {
    match override_for(key) {
        Some(value) => value,
        None if withheld_from_tests(key) => None,
        None => std::env::var_os(key),
    }
}

/// `std::env::var` that honours the current thread's override.
pub fn var(key: &str) -> Result<String, VarError> {
    match var_os(key) {
        Some(value) => value.into_string().map_err(VarError::NotUnicode),
        None => Err(VarError::NotPresent),
    }
}

/// `std::env::vars_os` that honours the current thread's overrides: a pinned
/// variable replaces the process value and a hidden one is omitted.
///
/// Readers that snapshot the whole environment (for example the base
/// environment of a launched agent) use this so a test's pin reaches them
/// exactly as it reaches [`var_os`].
pub fn vars_os() -> Vec<(OsString, OsString)> {
    let overrides = OVERRIDES.with(|overrides| overrides.borrow().clone());
    if overrides.is_empty() {
        return process_vars_os().collect();
    }
    let mut vars: Vec<_> = process_vars_os()
        .filter(|(key, _)| {
            key.to_str()
                .is_none_or(|key| !overrides.contains_key(&identity(key)))
        })
        .collect();
    vars.extend(
        overrides
            .into_iter()
            .filter_map(|(key, value)| value.map(|value| (OsString::from(key), value))),
    );
    vars
}

/// A copy of one thread's overrides, for carrying them to a worker thread or
/// a child process the thread starts.
#[derive(Clone, Default)]
pub struct EnvOverrides(HashMap<String, Option<OsString>>);

/// The current thread's overrides.
pub fn overrides() -> EnvOverrides {
    EnvOverrides(OVERRIDES.with(|overrides| overrides.borrow().clone()))
}

impl EnvOverrides {
    /// Each override: `Some(value)` when pinned, `None` when hidden.
    pub fn iter(&self) -> impl Iterator<Item = (&str, Option<&std::ffi::OsStr>)> {
        self.0
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_deref()))
    }

    /// Makes these the current thread's overrides until the guard drops.
    pub fn install(&self) -> ScopedEnvOverrides {
        let previous = OVERRIDES.with(|overrides| overrides.replace(self.0.clone()));
        ScopedEnvOverrides {
            previous,
            _not_send: PhantomData,
        }
    }
}

/// RAII guard restoring the overrides [`EnvOverrides::install`] replaced.
pub struct ScopedEnvOverrides {
    previous: HashMap<String, Option<OsString>>,
    _not_send: PhantomData<*const ()>,
}

impl Drop for ScopedEnvOverrides {
    fn drop(&mut self) {
        let previous = std::mem::take(&mut self.previous);
        OVERRIDES.with(|overrides| *overrides.borrow_mut() = previous);
    }
}

/// RAII guard pinning or hiding one variable for the current thread only.
///
/// Nested guards restore the previous override on drop. The guard is not
/// `Send`: the override lives in thread-local storage.
pub struct ScopedEnvOverride {
    key: String,
    previous: Option<Option<OsString>>,
    _not_send: PhantomData<*const ()>,
}

impl ScopedEnvOverride {
    /// Pins `key` to `value` for the current thread.
    pub fn set(key: &'static str, value: impl Into<OsString>) -> Self {
        Self::install(key, Some(value.into()))
    }

    /// Hides `key` for the current thread, as if it were unset.
    pub fn unset(key: &'static str) -> Self {
        Self::install(key, None)
    }

    fn install(key: &'static str, value: Option<OsString>) -> Self {
        let key = identity(key);
        let previous =
            OVERRIDES.with(|overrides| overrides.borrow_mut().insert(key.clone(), value));
        Self {
            key,
            previous,
            _not_send: PhantomData,
        }
    }
}

impl Drop for ScopedEnvOverride {
    fn drop(&mut self) {
        OVERRIDES.with(|overrides| {
            let mut overrides = overrides.borrow_mut();
            match self.previous.take() {
                Some(previous) => overrides.insert(self.key.clone(), previous),
                None => overrides.remove(&self.key),
            };
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Keys no process ever sets, so the process-env fallback is deterministic.
    const KEY: &str = "GWT_SPEC_4072_OVERRIDE_PROBE";

    #[test]
    fn an_override_is_seen_only_by_its_own_thread_and_restores_on_drop() {
        assert_eq!(var_os(KEY), None);
        {
            let _pin = ScopedEnvOverride::set(KEY, "outer");
            assert_eq!(var(KEY).as_deref(), Ok("outer"));
            {
                let _nested = ScopedEnvOverride::set(KEY, "inner");
                assert_eq!(var(KEY).as_deref(), Ok("inner"));
                let seen_elsewhere = std::thread::spawn(|| var_os(KEY)).join().unwrap();
                assert_eq!(seen_elsewhere, None, "another thread must not see the pin");
            }
            assert_eq!(var(KEY).as_deref(), Ok("outer"));
        }
        assert_eq!(override_for(KEY), None);
        assert_eq!(var_os(KEY), None);
    }

    #[test]
    fn a_snapshot_applies_the_pins_and_omits_hidden_variables() {
        let _pin = ScopedEnvOverride::set(KEY, "pinned");
        let _hidden = ScopedEnvOverride::unset("PATH");
        let snapshot = vars_os();
        assert!(snapshot
            .iter()
            .any(|(key, value)| key == KEY && value == "pinned"));
        assert!(!snapshot.iter().any(|(key, _)| key
            .to_str()
            .is_some_and(|key| identity(key) == identity("PATH"))));
        assert!(std::env::var_os("PATH").is_some());
    }

    #[test]
    fn captured_overrides_carry_to_another_thread_and_restore_on_drop() {
        let _pin = ScopedEnvOverride::set(KEY, "carried");
        let captured = overrides();
        let seen = std::thread::spawn(move || {
            let before = var_os(KEY);
            let inside = {
                let _installed = captured.install();
                var_os(KEY)
            };
            (before, inside, var_os(KEY))
        })
        .join()
        .unwrap();
        assert_eq!(seen, (None, Some("carried".into()), None));
    }

    #[test]
    fn unset_hides_a_variable_the_process_environment_defines() {
        // Every process has PATH; hiding it must not touch the process env.
        let process_path = std::env::var_os("PATH");
        assert!(process_path.is_some());
        {
            let _hidden = ScopedEnvOverride::unset("PATH");
            assert_eq!(var_os("PATH"), None);
            assert_eq!(var("PATH"), Err(VarError::NotPresent));
            assert_eq!(std::env::var_os("PATH"), process_path);
        }
        assert_eq!(var_os("PATH"), process_path);
    }

    /// SPEC #4072 AC-9: a test started inside an agent window must not take
    /// the window's launch markers for its own input.
    #[test]
    fn a_test_process_does_not_inherit_the_agent_window_markers() {
        for marker in AGENT_WINDOW_MARKERS {
            assert_eq!(var_os(marker), None, "{marker} leaked into a test");
            assert!(!vars_os().iter().any(|(key, _)| key == marker));
            let _pin = ScopedEnvOverride::set(marker, "pinned");
            assert_eq!(var(marker).as_deref(), Ok("pinned"));
            assert!(vars_os()
                .iter()
                .any(|(key, value)| key == marker && value == "pinned"));
        }
    }

    /// CI runners never set the markers, so the leak is reproduced by handing
    /// them to a child copy of this test binary.
    #[cfg(unix)]
    #[test]
    // gwt-core depends on this crate. Unix needs no window suppression, and
    // current_exe is an absolute executable path rather than a PATH lookup.
    #[allow(clippy::disallowed_methods)]
    fn markers_in_the_process_environment_are_hidden_from_tests() {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.args([
            "--exact",
            "env::tests::a_test_process_does_not_inherit_the_agent_window_markers",
        ]);
        for marker in AGENT_WINDOW_MARKERS {
            child.env(marker, "/leaked/from/the/agent/window");
        }
        let output = child.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    }

    /// Windows resolves environment names case-insensitively, so the
    /// override must too.
    #[cfg(windows)]
    #[test]
    fn windows_override_keys_ignore_case() {
        let _hidden = ScopedEnvOverride::unset("Path");
        assert_eq!(var_os("PATH"), None);
        assert_eq!(override_for("path"), Some(None));
    }
}
