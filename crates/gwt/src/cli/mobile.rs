//! PC-only mobile controls use the running GUI's private tray lock.
use super::{serde_as_api_error, SpecOpsError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MobileCommand {
    Disable,
    RestoreDisabled(
        crate::mobile_connection::HostBinding,
        gwt_core::repo_hash::ProjectKey,
    ),
    ListDevices,
    Status,
    Revoke(uuid::Uuid),
}

pub(super) fn run(command: MobileCommand, out: &mut String) -> Result<i32, SpecOpsError> {
    match command {
        MobileCommand::RestoreDisabled(binding, project) => {
            restore_disabled(binding, project).map_err(SpecOpsError::Operation)?;
            out.push_str("Mobile devices restored with access disabled.\n");
        }
        MobileCommand::Status => {
            let status: crate::mobile_host::MobileStatus =
                read_control("status", "mobile status", 256).map_err(SpecOpsError::Operation)?;
            out.push_str(&serde_json::to_string(&status).map_err(serde_as_api_error)?);
            out.push('\n');
        }
        MobileCommand::ListDevices => {
            let devices: Vec<crate::mobile_host::DeviceSummary> =
                read_control("list_devices", "mobile device list", 128 * 1024)
                    .map_err(SpecOpsError::Operation)?;
            out.push_str(&serde_json::to_string(&devices).map_err(serde_as_api_error)?);
            out.push('\n');
        }
        MobileCommand::Revoke(device_id) => {
            revoke(device_id).map_err(SpecOpsError::Operation)?;
            out.push_str("Mobile device revoked.\n");
        }
        MobileCommand::Disable => {
            disable().map_err(SpecOpsError::Operation)?;
            out.push_str("Mobile access disabled.\n");
        }
    }
    Ok(0)
}

fn restore_disabled(
    binding: crate::mobile_connection::HostBinding,
    project: gwt_core::repo_hash::ProjectKey,
) -> Result<(), String> {
    send(
        serde_json::json!({"operation":"restore_disabled","binding":binding,"project":project.as_str()}),
        "mobile device restoration",
    )
}

fn disable() -> Result<(), String> {
    send(
        serde_json::json!({"operation":"disable"}),
        "mobile shutdown",
    )
}

fn revoke(device_id: uuid::Uuid) -> Result<(), String> {
    send(
        serde_json::json!({"operation":"revoke", "device_id":device_id}),
        "mobile device revocation",
    )
}

fn read_control<T: serde::de::DeserializeOwned>(
    operation: &str,
    label: &str,
    limit: u64,
) -> Result<T, String> {
    use std::io::Read;
    let response = request(serde_json::json!({"operation":operation}))?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(format!(
            "could not get {label} (HTTP {})",
            response.status().as_u16()
        ));
    }
    // Bound reads even for chunked responses. Never echo raw control data on errors.
    let mut bytes = Vec::new();
    response
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| format!("could not read {label}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!("{label} too large"));
    }
    serde_json::from_slice(&bytes).map_err(|_| format!("invalid {label}"))
}

fn request(body: serde_json::Value) -> Result<reqwest::blocking::Response, String> {
    let owner = super::tray::lock::running_instance(&gwt_core::paths::gwt_home())
        .map_err(|_| "could not read the running GUI lock")?
        .ok_or("no running GUI found")?;
    crate::local_control::post_response(&owner, "/internal/mobile/control", &body)
}

fn send(body: serde_json::Value, action: &str) -> Result<(), String> {
    let status = request(body)?.status();
    if status != reqwest::StatusCode::NO_CONTENT {
        return Err(format!(
            "the running GUI did not confirm {action} (HTTP {})",
            status.as_u16()
        ));
    }
    Ok(())
}
