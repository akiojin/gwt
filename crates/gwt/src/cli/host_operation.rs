//! Client side of [`crate::host_operations`]: ask the running gwt to perform a
//! screen action for this project's PM.

use std::time::Duration;

use gwt_github::{client::ApiError, SpecOpsError};
use serde_json::{Map, Value};

use super::{CliEnv, CliParseError};
use crate::host_operations::{
    self, HostOperationRequest, HostOperationResponse, HostOperationStatus,
};

/// Longer than the running gwt waits for its own answer, so the caller hears
/// "still running" from gwt rather than a dropped connection.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(110);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostOperationCommand {
    pub operation: &'static str,
    pub params: Value,
    pub reason: Option<String>,
}

pub(super) fn parse(
    operation: &str,
    params: &Map<String, Value>,
) -> Result<HostOperationCommand, CliParseError> {
    let operation = host_operations::find(operation)
        .ok_or_else(|| CliParseError::UnknownSubcommand(operation.to_string()))?;
    let mut params = params.clone();
    let reason = match params.remove("reason") {
        None | Some(Value::Null) => None,
        Some(Value::String(reason)) => Some(reason),
        Some(_) => {
            return Err(CliParseError::InvalidParams(
                "reason must be a string".into(),
            ))
        }
    };
    let unknown: Vec<&str> = params
        .keys()
        .map(String::as_str)
        .filter(|key| !operation.params.contains(key))
        .collect();
    if !unknown.is_empty() {
        return Err(super::json_envelope::params_shape::unknown_params(
            operation.name,
            unknown,
            operation.params,
        ));
    }
    let params = Value::Object(params);
    host_operations::validate_request(operation, &params, reason.as_deref())
        .map_err(|error| CliParseError::InvalidParams(format!("{}: {error}", operation.name)))?;
    Ok(HostOperationCommand {
        operation: operation.name,
        params,
        reason,
    })
}

pub(super) fn run<E: CliEnv>(
    env: &E,
    command: HostOperationCommand,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let repo_path = gwt_core::paths::resolve_current_worktree_root(env.repo_path());
    let session_id = super::pm::ambient_session_id()
        .filter(|session| super::pm::session_is_registered_pm(&repo_path, session))
        .ok_or_else(|| {
            SpecOpsError::from(ApiError::PermissionDenied {
                message: format!(
                    "{} requires the project's registered PM; report the need to the PM on the Board",
                    command.operation
                ),
            })
        })?;
    let response: HostOperationResponse = super::open::request_running_gwt(
        host_operations::HOST_OPERATION_CONTROL_PATH,
        &HostOperationRequest {
            operation: command.operation.into(),
            params: command.params,
            reason: command.reason,
            repo_path,
            session_id,
        },
        REQUEST_TIMEOUT,
    )
    .map_err(ApiError::Unexpected)?;
    let failed = response.status == HostOperationStatus::Failed;
    out.push_str(&serde_json::to_string(&response).map_err(super::serde_as_api_error)?);
    out.push('\n');
    Ok(i32::from(failed))
}
