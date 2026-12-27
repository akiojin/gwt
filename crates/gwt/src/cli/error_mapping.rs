//! How a failure below the CLI becomes the error an operation answers with.
use std::io;

use gwt_github::{ApiError, SpecOpsError};

/// An `io::Error` from code that may have been talking to GitHub. What only
/// this machine produces stays local, so that a full disk is not told as a
/// connection to mend; the rest is a network failure. Code that never leaves
/// the machine uses [`SpecOpsError::LocalIo`] directly.
pub(super) fn io_as_api_error(err: io::Error) -> SpecOpsError {
    if is_local(&err) {
        SpecOpsError::LocalIo(err)
    } else {
        SpecOpsError::from(ApiError::Network(err.to_string()))
    }
}

fn is_local(err: &io::Error) -> bool {
    use io::ErrorKind;
    match err.kind() {
        ErrorKind::NotFound
        | ErrorKind::AlreadyExists
        | ErrorKind::PermissionDenied
        | ErrorKind::InvalidInput
        | ErrorKind::InvalidData
        | ErrorKind::WouldBlock
        | ErrorKind::NotADirectory
        | ErrorKind::IsADirectory
        | ErrorKind::DirectoryNotEmpty
        | ErrorKind::ReadOnlyFilesystem
        | ErrorKind::StorageFull
        | ErrorKind::QuotaExceeded
        | ErrorKind::FileTooLarge
        | ErrorKind::CrossesDevices
        | ErrorKind::InvalidFilename
        | ErrorKind::ArgumentListTooLong
        | ErrorKind::OutOfMemory => true,
        ErrorKind::ConnectionRefused
        | ErrorKind::ConnectionReset
        | ErrorKind::ConnectionAborted
        | ErrorKind::NotConnected
        | ErrorKind::HostUnreachable
        | ErrorKind::NetworkUnreachable
        | ErrorKind::NetworkDown
        | ErrorKind::TimedOut
        | ErrorKind::BrokenPipe
        | ErrorKind::UnexpectedEof => false,
        // The system named it and it is none of the above: too many open
        // files, a failing disk. GitHub's failures come as text.
        _ => err.raw_os_error().is_some(),
    }
}

pub(super) fn serde_as_api_error(err: serde_json::Error) -> SpecOpsError {
    SpecOpsError::Operation(err.to_string())
}

/// The answer when the caller has no gwt session identity (session-start
/// FR-005): that it has none, and how to get one inside gwt.
///
/// `operation` is what was refused; `variable` is the part of the identity it
/// did not find.
pub(crate) fn missing_session(operation: &str, variable: &str) -> String {
    format!(
        "{operation} requires {variable}, and this terminal has none, so nothing was changed. \
         Only gwt gives an agent its session. To get one, end this agent and choose \
         \"Restart agent\" in its gwt window, which continues its conversation, or start the \
         task again from its Issue. Do not set the variable by hand."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_of_this_machine_alone_is_not_the_networks() {
        let local = io_as_api_error(io::Error::new(io::ErrorKind::NotFound, "no such file"));
        assert!(matches!(local, SpecOpsError::LocalIo(_)));
        assert_eq!(local.to_string(), "no such file");
        let file = tempfile::NamedTempFile::new().unwrap();
        let not_a_folder = std::fs::read_dir(file.path()).unwrap_err();
        let full = io::Error::new(io::ErrorKind::StorageFull, "No space left on device");
        // Too many open files.
        #[cfg(unix)]
        let refused_by_the_system = io::Error::from_raw_os_error(24);
        #[cfg(not(unix))]
        let refused_by_the_system = io::Error::from_raw_os_error(4);
        for error in [not_a_folder, full, refused_by_the_system] {
            let told = error.to_string();
            let answer = io_as_api_error(error);
            assert!(matches!(answer, SpecOpsError::LocalIo(_)), "{told}");
            assert_eq!(answer.to_string(), told);
        }

        for error in [
            io::Error::other("gh failed"),
            io::Error::new(io::ErrorKind::TimedOut, "gh timed out"),
            io::Error::from(io::ErrorKind::ConnectionReset),
        ] {
            let told = error.to_string();
            let answer = io_as_api_error(error);
            assert!(
                matches!(answer, SpecOpsError::Api(ApiError::Network(_))),
                "{told}"
            );
        }
    }

    /// session-start AC-003: the refusal names what is missing and a step
    /// that ends inside gwt.
    #[test]
    fn a_terminal_without_a_session_is_told_how_to_get_one() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session =
            gwt_core::test_support::ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
        let _pane =
            gwt_core::test_support::ScopedEnvOverride::unset(gwt_agent::GWT_PANE_WS_URL_ENV);
        let dir = tempfile::tempdir().unwrap();
        let session = gwt_agent::GWT_SESSION_ID_ENV;
        for (operation, params, variable) in [
            ("verify.run", r#"{"commands":["git --version"]}"#, session),
            ("verify.status", "{}", session),
            ("execution.complete", "{}", session),
            ("execution.continue", r#"{"operation_id":"op-1"}"#, session),
            ("intake.outcome.record", r#"{"kind":"no_action"}"#, session),
            ("workflow.bypass", r#"{"mode":"chore"}"#, session),
            (
                "pane.send",
                r#"{"text":"hello"}"#,
                gwt_agent::GWT_PANE_WS_URL_ENV,
            ),
        ] {
            let mut env = crate::cli::TestEnv::new(dir.path().to_path_buf());
            env.stdin =
                format!(r#"{{"schema_version":1,"operation":"{operation}","params":{params}}}"#);
            let code = crate::cli::json_envelope::dispatch(&mut env, "gwtd");
            let answer = String::from_utf8_lossy(&env.stdout).into_owned();
            assert_ne!(code, 0, "{operation}: {answer}");
            for said in [variable, "Restart agent", "from its Issue"] {
                assert!(answer.contains(said), "{operation}: {said}: {answer}");
            }
        }
    }
}
