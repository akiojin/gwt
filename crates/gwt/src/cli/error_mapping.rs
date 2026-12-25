//! How a failure below the CLI becomes the error an operation answers with.
use std::io;

use gwt_github::{ApiError, SpecOpsError};

/// An `io::Error` from code that may have been talking to GitHub. A kind only
/// this machine produces stays local; the rest is a network failure. Code that
/// never leaves the machine uses [`SpecOpsError::LocalIo`] directly.
pub(super) fn io_as_api_error(err: io::Error) -> SpecOpsError {
    use io::ErrorKind;
    match err.kind() {
        ErrorKind::NotFound
        | ErrorKind::AlreadyExists
        | ErrorKind::PermissionDenied
        | ErrorKind::InvalidInput
        | ErrorKind::InvalidData
        | ErrorKind::WouldBlock => SpecOpsError::LocalIo(err),
        _ => SpecOpsError::from(ApiError::Network(err.to_string())),
    }
}

pub(super) fn serde_as_api_error(err: serde_json::Error) -> SpecOpsError {
    SpecOpsError::Operation(err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_of_this_machine_alone_is_not_the_networks() {
        let local = io_as_api_error(io::Error::new(io::ErrorKind::NotFound, "no such file"));
        assert!(matches!(local, SpecOpsError::LocalIo(_)));
        assert_eq!(local.to_string(), "no such file");
        let remote = io_as_api_error(io::Error::other("gh failed"));
        assert!(matches!(remote, SpecOpsError::Api(ApiError::Network(_))));
    }
}
