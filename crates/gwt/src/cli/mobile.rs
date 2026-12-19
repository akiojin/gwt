//! PC-only mobile controls use the running GUI's private tray lock.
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

fn send(body: serde_json::Value, action: &str) -> Result<(), String> {
    let owner = super::tray::lock::running_instance(&gwt_core::paths::gwt_home())
        .map_err(|_| "could not read the running GUI lock")?
        .ok_or("no running GUI found")?;
    let status = crate::local_control::post(&owner, "/internal/mobile/control", &body)?;
    if status != reqwest::StatusCode::NO_CONTENT {
        return Err(format!(
            "the running GUI did not confirm {action} (HTTP {})",
            status.as_u16()
        ));
    }
    Ok(())
}
