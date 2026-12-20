//! PC-only mobile controls use the running GUI's private tray lock.
pub(super) fn restore_disabled(
    binding: crate::mobile_connection::HostBinding,
    project: gwt_core::repo_hash::ProjectKey,
) -> Result<(), String> {
    send(
        serde_json::json!({"operation":"restore_disabled","binding":binding,"project":project.as_str()}),
        "mobile device restoration",
    )
}

pub(super) fn disable() -> Result<(), String> {
    send(
        serde_json::json!({"operation":"disable"}),
        "mobile shutdown",
    )
}

pub(super) fn revoke(device_id: uuid::Uuid) -> Result<(), String> {
    send(
        serde_json::json!({"operation":"revoke", "device_id":device_id}),
        "mobile device revocation",
    )
}

pub(super) fn list_devices() -> Result<Vec<crate::mobile_host::DeviceSummary>, String> {
    use std::io::Read;
    let response = request(serde_json::json!({"operation":"list_devices"}))?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(format!(
            "could not list mobile devices (HTTP {})",
            response.status().as_u16()
        ));
    }
    // Bound reads even for chunked responses. Never echo raw control data on errors.
    const MAX_BYTES: u64 = 128 * 1024;
    let mut bytes = Vec::new();
    response
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "could not read mobile device list")?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("mobile device list too large".into());
    }
    serde_json::from_slice(&bytes).map_err(|_| "invalid mobile device list".into())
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
