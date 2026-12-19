//! PC-only mobile controls use the running GUI's private tray lock.
pub(super) fn disable() -> Result<(), String> {
    let owner = super::tray::lock::running_instance(&gwt_core::paths::gwt_home())
        .map_err(|_| "could not read the running GUI lock")?
        .ok_or("no running GUI found")?;
    let status = crate::local_control::post(
        &owner,
        "/internal/mobile/control",
        &serde_json::json!({"operation": "disable"}),
    )?;
    if status != reqwest::StatusCode::NO_CONTENT {
        return Err(format!(
            "the running GUI did not confirm mobile shutdown (HTTP {})",
            status.as_u16()
        ));
    }
    Ok(())
}
