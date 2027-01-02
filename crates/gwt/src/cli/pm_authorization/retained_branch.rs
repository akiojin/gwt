//! What shows that the user keeps a branch (pm-self-completion-operations
//! FR-018): the settings name it, or the user's own recorded words do.

use std::{io, path::Path};

use serde_json::Value;

pub(super) const OPERATION: &str = "branch.restore_retained";

/// `before` is what GitHub says about the pull request, with its branch.
pub(super) fn require_kept(repo: &Path, params: &Value, before: &Value) -> io::Result<()> {
    let branch = before["branch"]
        .as_str()
        .ok_or_else(|| io::Error::other("the branch of the pull request is unknown"))?;
    if let Some(id) = params["retained_by"].as_str() {
        return gwt_core::retained_branch::keep(repo, branch, id);
    }
    let protected = crate::worktree::protected_by_settings().map_err(io::Error::other)?;
    if protected.contains(branch) {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "{OPERATION} refused: nothing shows that the user keeps {branch}. Pass `retained_by` with the id of the user's instruction that names this branch, or the user lists it in `protected_branches` in gwt's settings file. Nothing was changed on GitHub"
        ),
    ))
}
