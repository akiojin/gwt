//! Automatic tool updates that failed (tools-and-accounts FR-039).
//!
//! gwt updates tools while it starts, when nobody looks. Without a record the
//! same update fails at every start, and its reason is gone with the page.

use std::{collections::BTreeMap, path::PathBuf};

use gwt_core::timestamp::UtcTimestamp;
use serde::{Deserialize, Serialize};

use crate::agent_maintenance::MaintenanceResult;

/// How long the same version is left alone. What was in the way, such as the
/// network, may be gone by then.
const TRY_AGAIN_AFTER_SECS: i64 = 24 * 60 * 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FailedUpdate {
    /// The version it should have become.
    version: String,
    failed_at: UtcTimestamp,
    message: String,
}

type FailedUpdates = BTreeMap<String, FailedUpdate>;

fn path() -> PathBuf {
    gwt_core::paths::gwt_home().join("machine-state/agent-update-failures.json")
}

/// A record that cannot be read only costs one more attempt.
fn read() -> FailedUpdates {
    std::fs::read(path())
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn write(failures: &FailedUpdates) {
    let path = path();
    let written = serde_json::to_vec_pretty(failures)
        .map_err(std::io::Error::other)
        .and_then(|bytes| {
            if let Some(folder) = path.parent() {
                std::fs::create_dir_all(folder)?;
            }
            gwt_core::atomic_file::write_atomic(&path, &bytes)
        });
    if let Err(error) = written {
        tracing::warn!(%error, "a failed tool update was not recorded");
    }
}

/// Keeps why an update failed, or forgets it once there is nothing to put
/// right. `unattended` is the version an update nobody waits for was to bring;
/// a person who asked for one reads the answer on the page.
pub fn note(result: &MaintenanceResult, unattended: Option<&str>) {
    if result.success || result.not_out_yet {
        forget(&result.agent_id);
    } else if let Some(version) = unattended {
        remember_at(
            &result.agent_id,
            version,
            &result.message,
            UtcTimestamp::now(),
        );
    }
}

fn remember_at(tool: &str, version: &str, message: &str, failed_at: UtcTimestamp) {
    let mut failures = read();
    failures.insert(
        tool.into(),
        FailedUpdate {
            version: version.into(),
            failed_at,
            message: message.into(),
        },
    );
    write(&failures);
}

fn forget(tool: &str) {
    let mut failures = read();
    if failures.remove(tool).is_some() {
        write(&failures);
    }
}

/// Why the automatic update of `tool` to `version` failed, for the person to
/// read.
pub fn reason(tool: &str, version: &str) -> Option<String> {
    let failure = read().remove(tool)?;
    (failure.version == version)
        .then(|| format!("gwt could not update it by itself. {}", failure.message))
}

/// Whether gwt leaves the update of `tool` to `version` alone for now.
pub fn is_put_off(tool: &str, version: &str) -> bool {
    is_put_off_at(tool, version, UtcTimestamp::now())
}

fn is_put_off_at(tool: &str, version: &str, now: UtcTimestamp) -> bool {
    read().get(tool).is_some_and(|failure| {
        let passed = now.signed_duration_since(failure.failed_at).whole_seconds();
        // A clock that was set back must not put it off for longer.
        failure.version == version && (0..TRY_AGAIN_AFTER_SECS).contains(&passed)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_update_waits_a_day_or_for_a_newer_version() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let at = |seconds: i64| UtcTimestamp::from_unix_seconds(1_800_000_000 + seconds).unwrap();
        assert!(!is_put_off_at("grok", "1.0.122", at(0)));

        remember_at("grok", "1.0.122", "It still reports 1.0.92.", at(0));
        assert!(is_put_off_at(
            "grok",
            "1.0.122",
            at(TRY_AGAIN_AFTER_SECS - 1)
        ));
        assert!(!is_put_off_at("grok", "1.0.122", at(TRY_AGAIN_AFTER_SECS)));
        assert!(!is_put_off_at("grok", "1.0.122", at(-1)));
        assert!(!is_put_off_at("grok", "1.0.123", at(1)));
        assert!(!is_put_off_at("codex", "1.0.122", at(1)));
        assert!(reason("grok", "1.0.122")
            .unwrap()
            .contains("It still reports 1.0.92."));
        assert_eq!(reason("grok", "1.0.123"), None);

        forget("grok");
        assert_eq!(reason("grok", "1.0.122"), None);

        std::fs::write(path(), "not a record").unwrap();
        assert!(!is_put_off_at("grok", "1.0.122", at(1)));
    }

    #[test]
    fn only_what_a_person_can_put_right_is_kept() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let failed = MaintenanceResult {
            agent_id: "codex".into(),
            action: crate::agent_maintenance::MaintenanceAction::Update,
            before_version: None,
            after_version: None,
            success: false,
            message: "npm stopped.".into(),
            not_out_yet: false,
        };
        let not_out_yet = MaintenanceResult {
            not_out_yet: true,
            ..failed.clone()
        };
        let updated = MaintenanceResult {
            success: true,
            ..failed.clone()
        };
        note(&failed, None);
        assert_eq!(reason("codex", "2.0.0"), None, "a person read it");
        note(&not_out_yet, Some("2.0.0"));
        assert_eq!(reason("codex", "2.0.0"), None);
        for settled in [not_out_yet, updated] {
            note(&failed, Some("2.0.0"));
            assert!(is_put_off("codex", "2.0.0"));
            note(&settled, Some("2.0.0"));
            assert!(!is_put_off("codex", "2.0.0"));
        }
    }
}
