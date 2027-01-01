//! Shared user-home resolution and fail-closed test isolation (Issue #5339).
//!
//! This lives below gwt-core so settings and runtime paths cannot disagree.

use std::{
    ffi::{OsStr, OsString},
    path::{Component, Path, PathBuf},
    sync::OnceLock,
};

/// Key the shared thread-local override (SPEC #4072) uses for the user home.
const HOME_KEY: &str = "HOME";

/// Leaf prefix of the per-command temporary directory verify.run creates.
pub const VERIFICATION_COMMAND_TEMP_PREFIX: &str = "gwt-verify-";

pub fn gwt_home_override() -> Option<PathBuf> {
    crate::env::override_for(HOME_KEY)
        .flatten()
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

/// `dirs::home_dir` that honours a test's thread-local `ScopedGwtHome` pin.
///
/// Production readers that must keep the platform `dirs` resolution call this
/// instead of `dirs::home_dir()` (SPEC #4072 FR-003); without a pin it is
/// exactly `dirs::home_dir()`.
pub fn home_dir() -> Option<PathBuf> {
    gwt_home_override().or_else(dirs::home_dir)
}

/// Resolve the user-home root, isolating Cargo test executables by default.
pub fn user_home() -> Option<PathBuf> {
    if let Some(home) = gwt_home_override() {
        return Some(home);
    }
    let home = resolve_config_home_dir(
        crate::env::var_os(HOME_KEY),
        crate::env::var_os("USERPROFILE"),
        dirs::home_dir,
    );
    if is_test_process() {
        if let Some(home) = &home {
            if is_isolated(home) {
                return Some(home.clone());
            }
        }
        static TEST_HOME: OnceLock<PathBuf> = OnceLock::new();
        return Some(
            TEST_HOME
                .get_or_init(|| {
                    std::env::temp_dir()
                        .join("gwt-cargo-test-home")
                        .join(std::process::id().to_string())
                })
                .clone(),
        );
    }
    home
}

/// Keep a derived third-party config path, such as Codex's, in test storage.
///
/// Cargo test processes redirect an unisolated path to the same relative
/// location under [`user_home`], as `user_home` does for HOME, so fixtures and
/// their worker threads cannot write the real account config. Production
/// returns the path unchanged (SPEC #5082 AC-22).
pub fn test_isolated_config_path(path: PathBuf, home_relative: &Path) -> PathBuf {
    if (is_test_process() || gwt_home_override().is_some()) && !is_isolated(&path) {
        if let Some(home) = user_home() {
            return home.join(home_relative);
        }
    }
    path
}

pub(crate) fn resolve_config_home_dir(
    home: Option<OsString>,
    userprofile: Option<OsString>,
    fallback: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    home.filter(|value| !value.is_empty())
        .or_else(|| userprofile.filter(|value| !value.is_empty()))
        .map(PathBuf::from)
        .or_else(fallback)
}

pub(crate) fn is_test_process() -> bool {
    static IS_TEST: OnceLock<bool> = OnceLock::new();
    *IS_TEST.get_or_init(|| {
        cfg!(test)
            || std::env::current_exe()
                .ok()
                .is_some_and(|exe| is_cargo_test_binary(&exe))
    })
}

fn is_cargo_test_binary(exe: &Path) -> bool {
    exe.parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == "deps")
        && exe.file_name().and_then(OsStr::to_str).is_some_and(|name| {
            name.strip_suffix(".exe")
                .unwrap_or(name)
                .rsplit_once('-')
                .is_some_and(|(target, hash)| {
                    !target.is_empty()
                        && !hash.is_empty()
                        && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
        })
}

/// Panic before test config IO can access a path outside temporary storage.
///
/// Recovery is to use a TempDir with ScopedGwtHome, or pass an explicit
/// temporary path. No environment opt-out is accepted. Symlinks and `..`
/// are resolved before checking; this function never creates or changes files.
#[track_caller]
pub fn assert_test_path(path: &Path) {
    if is_test_process() || gwt_home_override().is_some() {
        assert!(
            is_isolated(path),
            "test HOME isolation: refusing access to {}; use TempDir and ScopedGwtHome",
            path.display()
        );
    }
}

fn is_isolated(path: &Path) -> bool {
    // Environment temp roots can be set to / or HOME. Only OS-owned roots
    // may authorize test IO; nested verification directories remain covered.
    #[cfg(windows)]
    if windows_user_temp_dir()
        .and_then(|temporary| temporary.canonicalize().ok())
        .is_some_and(|temporary| is_isolated_under(path, &temporary))
    {
        return true;
    }
    // Nested verification narrows TMPDIR. Parent fixtures still belong to
    // the OS user's temporary directory, which confstr resolves independently.
    #[cfg(target_os = "macos")]
    if macos_user_temp_dir()
        .and_then(|temporary| temporary.canonicalize().ok())
        .is_some_and(|temporary| is_isolated_under(path, &temporary))
    {
        return true;
    }
    // verify.run may relocate a command's temp base to another volume (#7344).
    // Trust only its fresh per-command leaf, never the base or another TEMP.
    if verification_command_temp_dir().is_some_and(|temporary| is_isolated_under(path, &temporary))
    {
        return true;
    }
    // Socket fixtures deliberately use the OS short temp root when TMPDIR
    // is a long per-user or per-verification directory. Resolve /tmp's macOS
    // alias, and apply the same parent/leaf checks to this trusted root.
    #[cfg(unix)]
    if ["/tmp", "/var/tmp"].iter().any(|root| {
        Path::new(root)
            .canonicalize()
            .is_ok_and(|temporary| is_isolated_under(path, &temporary))
    }) {
        return true;
    }
    false
}

fn verification_command_temp_dir() -> Option<PathBuf> {
    let temporary = std::env::temp_dir().canonicalize().ok()?;
    temporary
        .file_name()?
        .to_str()?
        .starts_with(VERIFICATION_COMMAND_TEMP_PREFIX)
        .then_some(temporary)
}

#[cfg(windows)]
fn windows_user_temp_dir() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::{
        core::{Owned, PWSTR},
        Win32::{
            Foundation::HANDLE,
            Security::TOKEN_QUERY,
            System::Threading::{GetCurrentProcess, OpenProcessToken},
            UI::Shell::GetUserProfileDirectoryW,
        },
    };

    // KnownFolder lookup can fail when tests replace USERPROFILE before its
    // first call. Query the OS profile of the process token instead.
    // SAFETY: the current process is valid, token is writable, and Owned
    // takes ownership only after OpenProcessToken returns a valid handle.
    let token = unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        Owned::new(token)
    };
    let mut length = 0;
    // SAFETY: a null buffer queries the required size, including the NUL.
    let _ = unsafe { GetUserProfileDirectoryW(*token, None, &mut length) };
    if length == 0 {
        return None;
    }
    let mut buffer = vec![0u16; length as usize];
    // SAFETY: buffer has the requested length and remains live for the call.
    unsafe { GetUserProfileDirectoryW(*token, Some(PWSTR(buffer.as_mut_ptr())), &mut length) }
        .ok()?;
    buffer.truncate(length as usize);
    if buffer.pop() != Some(0) {
        return None;
    }
    Some(PathBuf::from(OsString::from_wide(&buffer)).join("AppData/Local/Temp"))
}

#[cfg(target_os = "macos")]
fn macos_user_temp_dir() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;

    // SAFETY: confstr accepts a null buffer when querying the required size.
    let length = unsafe { libc::confstr(libc::_CS_DARWIN_USER_TEMP_DIR, std::ptr::null_mut(), 0) };
    if length == 0 {
        return None;
    }
    let mut buffer = vec![0u8; length];
    // SAFETY: the buffer has the requested length and remains live for the call.
    let written = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_TEMP_DIR,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
        )
    };
    if written != length || buffer.pop() != Some(0) {
        return None;
    }
    Some(PathBuf::from(OsString::from_vec(buffer)))
}

fn is_isolated_under(path: &Path, temporary: &Path) -> bool {
    let Some(resolved) = resolved_path(path) else {
        return false;
    };
    // Atomic publication writes a sibling and replaces the leaf itself.
    // An outside symlink pointing INTO temp must not authorize that write.
    resolved.starts_with(temporary)
        && path
            .parent()
            .and_then(resolved_path)
            .is_some_and(|parent| parent.starts_with(temporary))
}

/// Where `path` really is, or `None` where nothing is.
///
/// While another thread replaces a file, Windows refuses a look at it, or tells
/// of the place where the old one waits for its end. Neither is the answer
/// before it has stayed for a while.
fn real_place(path: &Path) -> std::io::Result<Option<PathBuf>> {
    let look = || match std::fs::symlink_metadata(path) {
        Ok(_) => path.canonicalize().and_then(|place| {
            if is_place_of_replaced_files(&place) {
                return Err(std::io::Error::other("the file is just replaced"));
            }
            Ok(Some(place))
        }),
        // Below a regular file nothing can be created, so keep
        // the lexical remainder like a missing path.
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    };
    let mut place = look();
    let again = if cfg!(windows) { 25 } else { 0 };
    for _ in 0..again {
        if place.is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        place = look();
    }
    place
}

/// NTFS keeps a replaced file that is still open in `$Extend\$Deleted`.
fn is_place_of_replaced_files(place: &Path) -> bool {
    cfg!(windows)
        && place
            .components()
            .any(|part| part.as_os_str() == "$Deleted")
}

/// Resolve existing ancestors too, since the final file may not exist yet.
fn resolved_path(path: &Path) -> Option<PathBuf> {
    // Windows absolute() normalizes `..` before we could inspect it below.
    if path.components().any(|part| part == Component::ParentDir) {
        return None;
    }
    let absolute = std::path::absolute(path).ok()?;
    let mut resolved = PathBuf::new();
    for component in absolute.components() {
        match component {
            // A Windows drive prefix alone is not the absolute root. In
            // particular, `\\?\C:` cannot be opened until RootDir is appended.
            Component::Prefix(prefix) => resolved.push(prefix.as_os_str()),
            Component::CurDir => {}
            // create_dir_all(original_path) can create an escaped ancestor
            // before traversing back into temp. Reject rather than normalize.
            Component::ParentDir => return None,
            component => {
                resolved.push(component.as_os_str());
                if let Some(place) = real_place(&resolved).ok()? {
                    resolved = place;
                }
            }
        }
    }
    Some(resolved)
}

/// Thread-local user-home override shared by every gwt crate.
#[cfg(any(test, feature = "test-support"))]
pub struct ScopedGwtHome {
    _home: crate::env::ScopedEnvOverride,
}

#[cfg(any(test, feature = "test-support"))]
impl ScopedGwtHome {
    pub fn set(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref();
        assert!(
            is_isolated(path),
            "test HOME isolation: ScopedGwtHome requires a temporary home"
        );
        Self {
            _home: crate::env::ScopedEnvOverride::set(HOME_KEY, path),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_home_does_not_query_the_os_fallback() {
        assert_eq!(
            resolve_config_home_dir(Some("home-env".into()), None, || {
                panic!("HOME must not query the OS fallback")
            }),
            Some(PathBuf::from("home-env"))
        );
        assert_eq!(
            resolve_config_home_dir(Some("".into()), Some("userprofile-env".into()), || {
                panic!("USERPROFILE must not query the OS fallback")
            }),
            Some(PathBuf::from("userprofile-env"))
        );
    }

    /// gwt writes a file next to its place and moves it there, and another
    /// thread can ask for the same file at that moment.
    #[test]
    fn a_file_that_is_just_replaced_is_still_in_the_test_storage() {
        let temporary = tempfile::tempdir().unwrap();
        let config = temporary.path().join("config.toml");
        std::fs::write(&config, "0").unwrap();
        let (asking, asked) = std::sync::mpsc::channel::<()>();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let asked = asked;
                let next = temporary.path().join("next.toml");
                while asked.try_recv() == Err(std::sync::mpsc::TryRecvError::Empty) {
                    std::fs::write(&next, "1").unwrap();
                    // Windows can refuse the move too while the other looks.
                    let _ = std::fs::rename(&next, &config);
                }
            });
            let asking = asking;
            for _ in 0..500 {
                assert!(is_isolated(&config));
            }
            drop(asking);
        });
    }

    #[cfg(unix)]
    #[test]
    // gwt-core depends on this crate. Unix needs no window suppression, and
    // current_exe is an absolute executable path rather than a PATH lookup.
    #[allow(clippy::disallowed_methods)]
    fn configured_temp_root_cannot_disable_the_guard() {
        // The child only constructs a protected path; it never writes to HOME.
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "settings::tests::explicit_global_config_path_rejects_an_unisolated_home",
            ])
            .env("TMPDIR", "/")
            .env("TMP", "/")
            .env("TEMP", "/")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
    }

    #[cfg(unix)]
    #[test]
    // Same child-process shape as configured_temp_root_cannot_disable_the_guard.
    #[allow(clippy::disallowed_methods)]
    fn relocated_verification_command_temp_isolates_only_its_own_leaf() {
        // #7344: verify.run may place a command's temp base on another volume.
        // The target dir stands in for that volume: it is outside the OS temp roots.
        let exe = std::env::current_exe().unwrap();
        let base = exe.parent().unwrap().parent().unwrap();
        let run_child = |temporary: &Path| {
            std::process::Command::new(&exe)
                .args([
                    "--exact",
                    "home::tests::scoped_home_is_nested_and_thread_local",
                ])
                .env("TMPDIR", temporary)
                .env("TMP", temporary)
                .env("TEMP", temporary)
                .output()
                .unwrap()
        };
        let command_temp = tempfile::Builder::new()
            .prefix(VERIFICATION_COMMAND_TEMP_PREFIX)
            .tempdir_in(base)
            .unwrap();
        let output = run_child(command_temp.path());
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let other = tempfile::Builder::new()
            .prefix("gwt-other-")
            .tempdir_in(base)
            .unwrap();
        assert!(!run_child(other.path()).status.success());
    }

    #[test]
    fn recognizes_cargo_tests_but_not_the_application() {
        assert!(is_cargo_test_binary(Path::new(
            "target/debug/deps/gwt-abc123"
        )));
        assert!(is_cargo_test_binary(Path::new(
            "target/debug/deps/gwt-123.exe"
        )));
        assert!(!is_cargo_test_binary(Path::new("target/debug/gwtd")));
        assert!(!is_cargo_test_binary(Path::new("/opt/app/deps/gwt-linux")));
        assert!(!is_cargo_test_binary(Path::new("target/debug/deps/gwt-")));
    }

    #[test]
    fn scoped_home_is_nested_and_thread_local() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let initial = user_home();
        let outer = ScopedGwtHome::set(first.path());
        assert_eq!(user_home(), Some(first.path().to_path_buf()));
        {
            let _inner = ScopedGwtHome::set(second.path());
            assert_eq!(user_home(), Some(second.path().to_path_buf()));
        }
        assert_eq!(user_home(), Some(first.path().to_path_buf()));
        assert_ne!(std::thread::spawn(user_home).join().unwrap(), user_home());
        drop(outer);
        assert_eq!(user_home(), initial);
    }

    /// SPEC #4072 FR-002: ScopedGwtHome is the generic keyed override, so a
    /// scoped HOME pin is what `crate::env::var_os("HOME")` reports too.
    #[test]
    fn scoped_home_rides_on_the_generic_env_override() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        assert_eq!(
            crate::env::var_os("HOME"),
            Some(home.path().as_os_str().to_os_string())
        );
    }

    /// A generic HOME override is honoured by the shared resolver and by the
    /// `dirs::home_dir` seam (SPEC #4072 AC-3) as well.
    #[test]
    fn a_generic_home_override_drives_user_home() {
        let home = tempfile::tempdir().unwrap();
        let _home = crate::env::ScopedEnvOverride::set("HOME", home.path());
        assert_eq!(user_home(), Some(home.path().to_path_buf()));
        assert_eq!(home_dir(), Some(home.path().to_path_buf()));
    }

    #[cfg(unix)]
    #[test]
    fn short_os_temp_home_is_isolated_too() {
        // Unix socket fixtures need /tmp even when TMPDIR is a longer,
        // per-verification directory (including macOS's per-user temp root).
        let home = tempfile::Builder::new().tempdir_in("/tmp").unwrap();
        let _home = ScopedGwtHome::set(home.path());
        crate::Settings::default().save_global().unwrap();
        assert!(home.path().join(".gwt/config.toml").is_file());
    }

    #[test]
    fn guard_rejects_parent_traversal() {
        let path =
            std::env::temp_dir().join("../../../../../../__gwt_protected_home__/.gwt/config.toml");
        assert!(std::panic::catch_unwind(|| assert_test_path(&path)).is_err());
    }

    #[test]
    fn guard_rejects_missing_ancestors_before_parent_traversal() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("must-not-be-created");
        let path = missing.join("../config.toml");
        assert!(std::panic::catch_unwind(|| {
            let _ = crate::atomic::write_atomic(&path, "forbidden");
        })
        .is_err());
        assert!(!missing.exists());
        assert!(!temp.path().join("config.toml").exists());
    }

    #[cfg(unix)]
    #[test]
    fn guard_rejects_symlinks_out_of_temporary_storage() {
        let temp = tempfile::tempdir().unwrap();
        let link = temp.path().join("escape");
        std::os::unix::fs::symlink("/", &link).unwrap();
        assert!(
            std::panic::catch_unwind(|| assert_test_path(&link.join(".gwt/config.toml"))).is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn guard_rejects_outside_leaf_symlinks_into_temporary_storage() {
        let arena = tempfile::tempdir().unwrap();
        let trusted = arena.path().join("trusted");
        std::fs::create_dir(&trusted).unwrap();
        let target = trusted.join("config.toml");
        std::fs::write(&target, "unchanged").unwrap();
        let outside_link = arena.path().join("outside-config.toml");
        std::os::unix::fs::symlink(&target, &outside_link).unwrap();
        assert!(!is_isolated_under(
            &outside_link,
            &trusted.canonicalize().unwrap()
        ));
        assert!(outside_link
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read_to_string(target).unwrap(), "unchanged");
    }
}
