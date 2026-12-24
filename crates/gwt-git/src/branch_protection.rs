//! SPEC #3200 — GitHub branch-protection adapter for autonomous-mode eligibility.
//! Verifies (read-only) required-status-checks existence, restricted merge perms,
//! and no-direct-push, distinguishing protection-absent from unverifiable-by-permission.
//!
//! Autonomous merge is only structurally safe when GitHub itself refuses to
//! merge an un-gated SHA. This adapter classifies the protection of the base
//! branch into one of three eligibility-relevant outcomes. The network fetch is
//! wired in a later phase; the pure classifier here is the testable core and
//! must fail closed: anything other than a fully verified protection is
//! gate-unavailable.

/// Branch-protection status relevant to autonomous-mode eligibility (FR-010).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BranchProtectionStatus {
    /// All three structural conditions are verified present: at least one
    /// required status check exists, merge permissions are restricted, and
    /// direct pushes to the branch are disallowed. Carries the required check
    /// contexts so a `vacuous green` (zero required checks) can never qualify.
    Verified { required_checks: Vec<String> },
    /// Protection is provably absent (e.g. GitHub `404` / empty protection).
    /// Gate-unavailable; routes to `NeedsHuman` with a "protection absent" reason.
    Absent,
    /// Protection could not be read because of token permissions (e.g. `403` on
    /// the admin-scoped protection endpoint). Distinct from `Absent` (FR-010,
    /// Sc 4): protection may well exist, we just cannot verify it — so still
    /// gate-unavailable, but the human-facing reason differs.
    Unreadable(String),
}

impl BranchProtectionStatus {
    /// Only a `Verified` status with at least one required check structurally
    /// backs an autonomous merge. Everything else is gate-unavailable.
    pub fn is_verified(&self) -> bool {
        matches!(self, BranchProtectionStatus::Verified { required_checks } if !required_checks.is_empty())
    }
}

/// Parse a `gh api .../branches/{branch}/protection` JSON body into a
/// [`BranchProtectionStatus`]. This is the success path (HTTP 200). Non-200
/// outcomes (`404`/`403`) are mapped by the caller to `Absent` / `Unreadable`
/// and never reach this parser. Fail-closed: a body missing a required condition
/// → `Absent` (callers route to gate-unavailable).
///
/// The two GitHub-enforceable structural conditions an autonomous merge relies
/// on are:
///   1. at least one **required status check** (so GitHub itself refuses to
///      merge until the gate's checks pass — the vacuous-green guard), and
///   2. **force pushes disabled** (the reviewed SHA cannot be silently rewritten).
///
/// NOTE: push `restrictions` are deliberately NOT required. GitHub only allows
/// user/team push restrictions on **organization** repositories (a PUT with
/// `restrictions` on a personal repo fails `422 "Only organization repositories
/// can have users and team restrictions"`). Requiring them would make autonomous
/// mode permanently unusable on personal repos, while adding no enforceable
/// protection there (the owner can always push directly regardless). They are
/// kept informational only.
pub fn parse_branch_protection(json: &str) -> BranchProtectionStatus {
    let value: serde_json::Value = match serde_json::from_str(json) {
        Ok(value) => value,
        Err(_) => return BranchProtectionStatus::Absent,
    };

    // (1) at least one required status check context must exist (vacuous-green guard).
    let required_checks = required_check_contexts(&value);

    // (2) force pushes are disabled: the reviewed SHA cannot be silently
    // rewritten out from under the gate.
    let force_push_disabled = value
        .get("allow_force_pushes")
        .and_then(|fp| fp.get("enabled"))
        .and_then(serde_json::Value::as_bool)
        .map(|enabled| !enabled)
        .unwrap_or(false);

    if !required_checks.is_empty() && force_push_disabled {
        BranchProtectionStatus::Verified { required_checks }
    } else {
        // Protection exists but does not structurally back autonomous merge.
        BranchProtectionStatus::Absent
    }
}

/// The checks a branch protection response requires, whatever else it allows.
pub fn required_check_contexts(protection: &serde_json::Value) -> Vec<String> {
    protection
        .get("required_status_checks")
        .and_then(|required| required.get("contexts"))
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .filter(|context| !context.trim().is_empty())
        .map(str::to_string)
        .collect()
}

/// Classify the outcome of a `gh api .../branches/{branch}/protection` call
/// into a [`BranchProtectionStatus`]. Fail-closed: only a successful (HTTP 200)
/// fetch is parsed; a `404` / "Not Found" maps to `Absent`; a `403` maps to
/// `Unreadable`; and any other failure (network, rate limit, unexpected) also
/// maps to `Unreadable` so the gate never treats an unknown error as
/// "protection genuinely absent" (SPEC #3200 FR-010, Sc 4).
pub fn classify_branch_protection_fetch(
    success: bool,
    stdout: &str,
    stderr: &str,
) -> BranchProtectionStatus {
    try_classify_branch_protection_fetch(success, stdout, stderr).unwrap_or_else(|error| {
        BranchProtectionStatus::Unreadable(format!("branch protection could not be read: {error}"))
    })
}

/// Checked classifier for scan transactions. Authoritative GitHub responses
/// such as 403/404 remain domain statuses; transport, timeout, and unexpected
/// command failures remain errors so a scan proposal can be discarded whole.
pub fn try_classify_branch_protection_fetch(
    success: bool,
    stdout: &str,
    stderr: &str,
) -> gwt_core::Result<BranchProtectionStatus> {
    if success {
        return Ok(parse_branch_protection(stdout));
    }
    // GitHub refuses over-quota reads with 403 too. That says nothing about
    // the branch, so it stays an error and the scan is taken again.
    if gwt_core::github_quota::is_rate_limit_stderr(stderr) {
        return Err(gwt_core::GwtError::Git(format!(
            "gh branch protection: {}",
            stderr.trim()
        )));
    }
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("404") || lower.contains("not found") {
        Ok(BranchProtectionStatus::Absent)
    } else if lower.contains("403") {
        Ok(BranchProtectionStatus::Unreadable(format!(
            "branch protection not readable with this token: {}",
            stderr.trim()
        )))
    } else {
        Err(gwt_core::GwtError::Git(format!(
            "gh branch protection: {}",
            stderr.trim()
        )))
    }
}

/// Fetch the base-branch protection for `repo_slug` (`owner/repo`) and `branch`
/// via `gh api`, returning a fail-closed [`BranchProtectionStatus`]. Never
/// errors: a failure to spawn `gh`, or any non-200 response, yields a
/// gate-unavailable status rather than an `Err` (SPEC #3200 FR-010).
pub fn fetch_branch_protection(repo_slug: &str, branch: &str) -> BranchProtectionStatus {
    try_fetch_branch_protection(repo_slug, branch).unwrap_or_else(|error| {
        BranchProtectionStatus::Unreadable(format!("branch protection could not be read: {error}"))
    })
}

/// Checked variant used by deadline-integral scans.
pub fn try_fetch_branch_protection(
    repo_slug: &str,
    branch: &str,
) -> gwt_core::Result<BranchProtectionStatus> {
    let hub = gwt_core::process_console::global();
    let endpoint = format!("repos/{repo_slug}/branches/{branch}/protection");
    let args = [
        "api",
        "-H",
        "Accept: application/vnd.github+json",
        &endpoint,
    ];
    let output = gwt_core::process_console::spawn_logged_blocking(
        &hub,
        gwt_core::process_console::ProcessKind::Gh,
        "gh",
        &args,
        gwt_core::process_console::SpawnOptions::new(format!("gh api {endpoint}")),
    )
    .map_err(|error| {
        gwt_core::GwtError::Git(format!(
            "could not run gh api for branch protection: {error}"
        ))
    })?;
    try_classify_branch_protection_fetch(output.success(), &output.stdout, &output.stderr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_checks_are_read_whatever_the_branch_allows() {
        let protection = serde_json::json!({
            "required_status_checks": {"contexts": ["build", " "]},
            "allow_force_pushes": {"enabled": true},
        });
        assert_eq!(required_check_contexts(&protection), ["build"]);
        assert_eq!(
            parse_branch_protection(&protection.to_string()),
            BranchProtectionStatus::Absent
        );
        assert!(required_check_contexts(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn fully_protected_branch_is_verified() {
        let json = r#"{
            "required_status_checks": {"contexts": ["build", "test"]},
            "restrictions": {"users": [], "teams": ["maintainers"]},
            "allow_force_pushes": {"enabled": false}
        }"#;
        let status = parse_branch_protection(json);
        assert!(status.is_verified());
        assert_eq!(
            status,
            BranchProtectionStatus::Verified {
                required_checks: vec!["build".to_string(), "test".to_string()]
            }
        );
    }

    #[test]
    fn zero_required_checks_is_not_verified_vacuous_green_guard() {
        let json = r#"{
            "required_status_checks": {"contexts": []},
            "restrictions": {"users": []},
            "allow_force_pushes": {"enabled": false}
        }"#;
        let status = parse_branch_protection(json);
        assert!(
            !status.is_verified(),
            "zero required checks must not qualify"
        );
        assert_eq!(status, BranchProtectionStatus::Absent);
    }

    #[test]
    fn personal_repo_without_restrictions_is_verified() {
        // Live-verified: GitHub forbids push `restrictions` on personal repos
        // ("Only organization repositories can have users and team restrictions").
        // Required checks + force-push disabled is the enforceable protection, so
        // a personal repo with restrictions:null MUST verify.
        let personal = r#"{"required_status_checks":{"contexts":["ci"]},"restrictions":null,"allow_force_pushes":{"enabled":false}}"#;
        assert!(
            parse_branch_protection(personal).is_verified(),
            "personal repo (restrictions:null) with required checks + no force-push verifies",
        );
    }

    #[test]
    fn force_push_enabled_is_not_verified() {
        let force_pushes = r#"{"required_status_checks":{"contexts":["build"]},"restrictions":null,"allow_force_pushes":{"enabled":true}}"#;
        assert!(
            !parse_branch_protection(force_pushes).is_verified(),
            "force-push enabled lets the reviewed SHA be rewritten — not verified",
        );
    }

    #[test]
    fn unparseable_body_fails_closed_to_absent() {
        assert_eq!(
            parse_branch_protection("not json"),
            BranchProtectionStatus::Absent
        );
        assert_eq!(
            parse_branch_protection("{}"),
            BranchProtectionStatus::Absent
        );
    }

    #[test]
    fn absent_and_unreadable_are_distinct_and_not_verified() {
        assert!(!BranchProtectionStatus::Absent.is_verified());
        assert!(!BranchProtectionStatus::Unreadable("403".into()).is_verified());
        assert_ne!(
            BranchProtectionStatus::Absent,
            BranchProtectionStatus::Unreadable("403".into())
        );
    }

    #[test]
    fn fetch_classifier_parses_a_200_body() {
        let body = r#"{
            "required_status_checks": {"contexts": ["build"]},
            "restrictions": {"users": []},
            "allow_force_pushes": {"enabled": false}
        }"#;
        let status = classify_branch_protection_fetch(true, body, "");
        assert!(status.is_verified());
    }

    #[test]
    fn fetch_classifier_maps_404_to_absent() {
        // `gh api` exits non-zero with a Not Found message when the branch has
        // no protection configured.
        let status = classify_branch_protection_fetch(false, "", "gh: Not Found (HTTP 404)");
        assert_eq!(status, BranchProtectionStatus::Absent);
    }

    #[test]
    fn fetch_classifier_maps_403_to_unreadable() {
        // A 403 means protection may exist but the token cannot read it —
        // distinct from Absent, still gate-unavailable.
        let status = classify_branch_protection_fetch(
            false,
            "",
            "gh: Resource not accessible by integration (HTTP 403)",
        );
        assert!(matches!(status, BranchProtectionStatus::Unreadable(_)));
        assert!(!status.is_verified());
    }

    #[test]
    fn fetch_classifier_unknown_failure_fails_closed_to_unreadable() {
        // Any other failure (network, rate limit, unexpected) must NOT be read
        // as Absent — fail closed to Unreadable so the gate stays unavailable.
        let status = classify_branch_protection_fetch(false, "", "could not resolve host");
        assert!(matches!(status, BranchProtectionStatus::Unreadable(_)));
    }

    /// Over quota GitHub answers 403 as well. Read as "not readable", it held
    /// back a merge until someone looked, though the next scan could read it.
    #[test]
    fn checked_fetch_classifier_keeps_a_rate_limit_apart_from_a_403() {
        for stderr in [
            "gh: API rate limit exceeded for user ID 1. (HTTP 403)",
            "gh: You have exceeded a secondary rate limit (HTTP 403)",
        ] {
            try_classify_branch_protection_fetch(false, "", stderr).expect_err(stderr);
        }
    }

    #[test]
    fn checked_fetch_classifier_preserves_transport_failure() {
        let error = try_classify_branch_protection_fetch(
            false,
            "",
            "operation deadline expired during gh api",
        )
        .expect_err("transport/deadline failure must remain typed");
        assert!(error.to_string().contains("deadline"));

        assert_eq!(
            try_classify_branch_protection_fetch(false, "", "gh: Not Found (HTTP 404)")
                .expect("404 is an authoritative absent result"),
            BranchProtectionStatus::Absent
        );
        assert!(matches!(
            try_classify_branch_protection_fetch(
                false,
                "",
                "gh: Resource not accessible by integration (HTTP 403)",
            )
            .expect("403 is an authoritative unreadable result"),
            BranchProtectionStatus::Unreadable(_)
        ));
    }
}
