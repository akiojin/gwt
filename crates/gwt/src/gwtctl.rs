//! `gwtctl`, the name of the command that agents and hooks call (Issue #9051).
//!
//! `gwtd` is both the resident process and that command. The command gets its
//! own name first and both names do the same, so that what already calls
//! `gwtd` keeps working (SPEC core/runtime-daemon FR-054).

use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
};

/// A launcher runs the `gwtd` its agent was started with. It names no
/// installation, so versions that share a home write the same bytes, and it is
/// no link, because `gwtd` finds its companions by its own file name.
const POSIX_LAUNCHER: &str = "#!/bin/sh\nexec \"${GWT_BIN_PATH:-gwtd}\" \"$@\"\n";

#[cfg(any(windows, test))]
const WINDOWS_LAUNCHER: &str = "@echo off\r\nsetlocal\r\n\
     if not defined GWT_BIN_PATH set \"GWT_BIN_PATH=gwtd\"\r\n\
     \"%GWT_BIN_PATH%\" %*\r\n";

/// The launchers for this system. Agents on Windows use both kinds of shell.
fn launchers() -> &'static [(&'static str, &'static str)] {
    #[cfg(windows)]
    return &[("gwtctl", POSIX_LAUNCHER), ("gwtctl.cmd", WINDOWS_LAUNCHER)];
    #[cfg(not(windows))]
    &[("gwtctl", POSIX_LAUNCHER)]
}

/// Put `gwtctl` on the `PATH` of a process that is about to be started. A
/// launch does not depend on it: `gwtd` stays available under its own name.
pub(crate) fn offer(env_vars: &mut HashMap<String, String>) {
    let dir = gwt_core::paths::gwt_command_dir();
    match install(&dir) {
        Ok(()) => {
            gwt_agent::prepare::prepend_dir_to_path(env_vars, &dir);
        }
        Err(error) => {
            tracing::warn!(%error, dir = %dir.display(), "gwtctl is not available to this launch");
        }
    }
}

fn install(dir: &Path) -> io::Result<()> {
    for (name, content) in launchers() {
        let path = dir.join(name);
        if is_installed(&path, content) {
            continue;
        }
        std::fs::create_dir_all(dir)?;
        gwt_core::atomic_file::write_atomic(&path, content.as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        }
    }
    Ok(())
}

fn is_installed(path: &PathBuf, content: &str) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let runnable = std::fs::symlink_metadata(path)
            .is_ok_and(|found| found.is_file() && found.permissions().mode() & 0o111 == 0o111);
        if !runnable {
            return false;
        }
    }
    std::fs::read(path).is_ok_and(|found| found == content.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_is_installed_once_and_repaired() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let dir = gwt_core::paths::gwt_command_dir();
        let path = std::env::join_paths(["/usr/bin"]).unwrap();
        let mut env = HashMap::from([("PATH".to_string(), path.into_string().unwrap())]);
        offer(&mut env);
        assert_eq!(
            std::env::split_paths(&env["PATH"]).next().as_deref(),
            Some(dir.as_path())
        );
        let command = dir.join("gwtctl");
        let written = std::fs::metadata(&command).unwrap().modified().unwrap();
        install(&dir).unwrap();
        assert_eq!(
            std::fs::metadata(&command).unwrap().modified().unwrap(),
            written,
            "an installed command is left alone"
        );
        std::fs::write(&command, "something else").unwrap();
        install(&dir).unwrap();
        assert_eq!(std::fs::read_to_string(&command).unwrap(), POSIX_LAUNCHER);
        assert!(WINDOWS_LAUNCHER.contains("GWT_BIN_PATH"));
    }

    #[test]
    fn a_launch_on_this_machine_finds_the_command() {
        use gwt_agent::LaunchRuntimeTarget::{Docker, Host};
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let offered = |target| {
            let mut env = HashMap::from([("PATH".to_string(), String::new())]);
            crate::launch_runtime::install_launch_gwt_bin_env(&mut env, target).unwrap();
            std::env::split_paths(&env["PATH"]).any(|dir| dir == gwt_core::paths::gwt_command_dir())
        };
        assert!(offered(Host));
        assert!(!offered(Docker), "the home is not in the container");
    }

    #[cfg(unix)]
    #[test]
    fn the_command_passes_everything_to_the_gwtd_of_its_agent() {
        use std::{
            io::Write,
            os::unix::fs::PermissionsExt,
            process::{Command, Stdio},
        };
        let temp = tempfile::tempdir().unwrap();
        install(temp.path()).unwrap();
        // The path of an installation may hold spaces.
        let gwtd = temp.path().join("an install").join("gwtd");
        std::fs::create_dir_all(gwtd.parent().unwrap()).unwrap();
        std::fs::write(&gwtd, "#!/bin/sh\nprintf '%s|' \"$@\"\ncat\nexit 7\n").unwrap();
        std::fs::set_permissions(&gwtd, std::fs::Permissions::from_mode(0o755)).unwrap();
        let run = |command: &mut Command| {
            let mut child = command
                .args(["hook", "event", "two words"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(b"{}").unwrap();
            let output = child.wait_with_output().unwrap();
            assert_eq!(output.status.code(), Some(7));
            assert_eq!(output.stdout, b"hook|event|two words|{}");
        };
        run(
            gwt_core::process::hidden_command(temp.path().join("gwtctl"))
                .env("GWT_BIN_PATH", &gwtd),
        );
        let path = std::env::join_paths([
            gwtd.parent().unwrap(),
            Path::new("/usr/bin"),
            Path::new("/bin"),
        ]);
        run(
            gwt_core::process::hidden_command(temp.path().join("gwtctl"))
                .env_remove("GWT_BIN_PATH")
                .env("PATH", path.unwrap()),
        );
    }
}
