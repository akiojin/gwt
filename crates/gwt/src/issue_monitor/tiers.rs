use super::*;

/// What the retired automatic tiers saved in a project's settings file. The
/// owner retired them on 2026-12-10 (Issue #4774): the PM decides an Issue's
/// level. The values stay in the file as they are, and no launch reads them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RetiredTiers {
    pub(super) launch_auto: Option<serde_json::Value>,
    pub(super) launch_tiers: Option<serde_json::Value>,
    pub(super) issue_tiers: Option<serde_json::Value>,
    pub(super) tier_overrides: Option<serde_json::Value>,
}

impl RetiredTiers {
    pub(super) fn of(prefs: &IssueMonitorPrefs) -> Self {
        Self {
            launch_auto: prefs.launch_auto.clone(),
            launch_tiers: prefs.launch_tiers.clone(),
            issue_tiers: prefs.issue_tiers.clone(),
            tier_overrides: prefs.tier_overrides.clone(),
        }
    }
}

/// Called only after the authoritative Work mutation has accepted `done`.
pub(crate) fn record_work_done_landing(
    target: &crate::agent_project_state::SessionWorkMutationTarget,
) -> io::Result<()> {
    use crate::cli::execution_state::ExecutionOwnerKey;
    let Some(execution) = crate::cli::execution_state::load(&target.work_event_root)
        .ok()
        .flatten()
    else {
        return Ok(());
    };
    let owner = ExecutionOwnerKey {
        kind: execution.owner_kind,
        number: execution.owner_number,
    }
    .canonical_work_owner_label();
    if execution.primary_session_id != target.session_id
        || target.owner.as_deref() != Some(owner.as_str())
    {
        return Ok(());
    }
    crate::work_results::record_landing(&target.work_event_root, execution.owner_number)
}
