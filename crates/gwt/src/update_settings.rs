//! App-wide automatic-update preference and one-time project migration.

use std::{fs, io, path::Path};

use gwt_config::Settings;
use gwt_core::update::UpdateChannel;
use serde::{Deserialize, Serialize};

use crate::scheduler::{
    load_scheduler_prefs, scheduler_prefs_path_for_repo_path, SchedulerPrefs, SchedulerUpdateDrain,
    SchedulerUpdateDrainReason,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub auto_apply_updates: Option<bool>,
    pub auto_apply_updates_effective: bool,
    /// The project's current admission hold, rather than saved inactive metadata.
    pub update_drain: Option<SchedulerUpdateDrain>,
    /// Issue #7248: the last settled apply, shown in Settings status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_apply_result: Option<gwt_core::update::UpdateApplyResult>,
    /// SPEC release-notes-window FR-030: the downloaded release of this install.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged_update: Option<StagedUpdate>,
    /// installer-and-update FR-108: the version that is installed and starts
    /// once Windows restarts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awaiting_os_restart: Option<String>,
    /// When gwt may update by itself.
    #[serde(default)]
    pub update_hours: UpdateHours,
    /// The releases the update check offers.
    #[serde(default)]
    pub update_channel: UpdateChannel,
    /// The updates of this install, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<gwt_core::update::UpdateApplyResult>,
}

/// How many updates the screen lists.
pub const HISTORY_ROWS: usize = 20;

/// When gwt may update by itself (installer-and-update FR-RC6). An update the
/// person asks for never waits for it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateHours {
    #[default]
    Any,
    /// 23:00 to 6:00 in this computer's time.
    Night,
}

impl UpdateHours {
    const NIGHT_STARTS: u32 = 23 * 60;
    const NIGHT_ENDS: u32 = 6 * 60;

    pub(crate) fn from_setting(value: Option<&str>) -> Self {
        match value {
            Some("night") => Self::Night,
            _ => Self::Any,
        }
    }

    fn as_setting(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::Night => "night",
        }
    }

    /// Whether an update may start at `minute` of the local day. An unknown
    /// time zone never blocks updates for good.
    pub fn allow(self, minute: Option<u32>) -> bool {
        match (self, minute) {
            (Self::Any, _) | (_, None) => true,
            (Self::Night, Some(minute)) => {
                !(Self::NIGHT_ENDS..Self::NIGHT_STARTS).contains(&minute)
            }
        }
    }

    pub fn allow_at(self, now: gwt_core::timestamp::UtcTimestamp) -> bool {
        // Only a restriction needs the time zone.
        self == Self::Any || self.allow(local_minute_at(now))
    }
}

/// Minute of the day of `at` in this computer's time zone.
fn local_minute_at(at: gwt_core::timestamp::UtcTimestamp) -> Option<u32> {
    let zone = crate::usage_collection::landed_host_timezone().filter(|zone| !zone.is_unknown())?;
    let local = jiff::Timestamp::from_second(at.timestamp())
        .ok()?
        .to_zoned_datetime(zone);
    Some(u32::try_from(local.hour()).ok()? * 60 + u32::try_from(local.minute()).ok()?)
}

/// The saved hours. Settings that cannot be read do not restrict updates:
/// automatic updates themselves are off then.
pub fn hours() -> UpdateHours {
    let path = gwt_core::paths::gwt_config_path();
    if !path.exists() {
        return UpdateHours::Any;
    }
    Settings::load_from_path(&path).map_or(UpdateHours::Any, |settings| {
        UpdateHours::from_setting(settings.update_hours.as_deref())
    })
}

pub fn set_hours(hours: UpdateHours) -> io::Result<()> {
    let path = gwt_core::paths::gwt_config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    Settings::persist_update_hours(&path, hours.as_setting()).map_err(io::Error::other)
}

pub fn set_channel(channel: UpdateChannel) -> io::Result<()> {
    let path = gwt_core::paths::gwt_config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    Settings::persist_update_channel(&path, channel.as_setting()).map_err(io::Error::other)
}

/// The hours as the running gwt last saw them. The drain tick asks every few
/// seconds, so it reads memory and never the settings file.
#[derive(Debug, Clone, Default)]
pub struct UpdateHoursGate {
    hours: Option<UpdateHours>,
    was_open: Option<bool>,
}

impl UpdateHoursGate {
    /// The settings were read or saved.
    pub fn learn(&mut self, hours: UpdateHours) {
        self.hours = Some(hours);
    }

    pub fn is_open(&mut self, now: gwt_core::timestamp::UtcTimestamp) -> bool {
        self.hours.get_or_insert_with(hours).allow_at(now)
    }

    /// Whether the hours began since the last call.
    pub fn just_opened(&mut self, now: gwt_core::timestamp::UtcTimestamp) -> bool {
        let open = self.is_open(now);
        self.was_open.replace(open) == Some(false) && open
    }
}

/// A downloaded release that waits to be applied by the running executable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedUpdate {
    pub version: String,
    /// The user put it off, so the next launch of this executable applies it.
    /// An automatic, held or older release is staged but never promised.
    pub applies_on_next_start: bool,
}

pub fn awaiting_os_restart() -> Option<String> {
    gwt_core::update::update_awaiting_os_restart().map(|marker| marker.to_version)
}

/// What the pending manifest says about this executable. A payload another
/// executable staged belongs to that install and is not reported here.
pub fn staged_update() -> Option<StagedUpdate> {
    use gwt_core::update;
    let manifest = update::load_pending_update_manifest()?;
    let exe = std::env::current_exe().ok()?;
    let target = manifest.target_for(&exe);
    if target == update::PendingUpdateTarget::AnotherExecutable {
        return None;
    }
    let applies_on_next_start = target == update::PendingUpdateTarget::ThisExecutable
        && update::pending_version_is_newer(&manifest.version, &update::effective_current_version())
        // Automatic releases follow another rule at startup, so ask only
        // whether the user's own choice permits it.
        && manifest.permits_startup_apply(false, false)
        && update::load_update_resume_marker()
            .is_none_or(|marker| marker.to_version != manifest.version);
    Some(StagedUpdate {
        version: manifest.version,
        applies_on_next_start,
    })
}

/// Read the global preference and this project's effective admission hold.
/// Status reads preserve raw drain metadata and never migrate or write either source.
pub fn status(project_root: &Path) -> io::Result<Status> {
    let auto_apply_updates = configured()?;
    let prefs = load_scheduler_prefs(&scheduler_prefs_path_for_repo_path(project_root))?;
    let mut update_drain = prefs.effective_update_drain().cloned();
    if let Some(drain) = update_drain.as_mut() {
        let wait = gwt_core::update::load_update_wait_observation(project_root).filter(|wait| {
            wait.version == drain.version
                && matches!((
                    gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(&wait.observed_at),
                    gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(&drain.since),
                ), (Ok(observed), Ok(since)) if observed >= since)
        });
        if let Some(blockers) = wait.as_ref().and_then(|wait| {
            serde_json::from_str::<Vec<crate::update_drain::UpdateBlocker>>(&wait.reason).ok()
        }) {
            drain.blocking = blockers;
        }
    }
    Ok(Status {
        auto_apply_updates,
        auto_apply_updates_effective: auto_apply_updates.unwrap_or(false),
        update_drain,
        last_apply_result: gwt_core::update::load_update_apply_result(),
        staged_update: staged_update(),
        awaiting_os_restart: awaiting_os_restart(),
        update_hours: hours(),
        update_channel: UpdateChannel::current(),
        history: gwt_core::update::load_own_update_history(HISTORY_ROWS),
    })
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct LegacyPrefs {
    autonomous_mode: bool,
    auto_apply_updates: Option<bool>,
}

/// Preserve an old drain's origin before project preferences discard the old
/// update override. Explicit legacy OFF identifies a manual-click drain even
/// when the project's autonomous mode was ON.
pub(crate) fn decode_project_prefs(content: &str) -> Result<SchedulerPrefs, serde_json::Error> {
    decode_stored_project_prefs(content).map(|(prefs, _)| prefs)
}

fn decode_stored_project_prefs(
    content: &str,
) -> Result<(SchedulerPrefs, Option<bool>), serde_json::Error> {
    // A serde flatten buffer loses JSON's numeric map-key conversion, which
    // monitor launch maps require. Keep JSON's own value deserializer instead.
    let mut value: serde_json::Value = serde_json::from_str(content)?;
    let legacy_override = value
        .get("auto_apply_updates")
        .cloned()
        .map(serde_json::from_value::<Option<bool>>)
        .transpose()?
        .flatten();
    if let Some(continuity) = value.get("last_auto_max_active_agents").cloned() {
        value["max_active_agents"] = continuity;
    }
    let mut prefs = SchedulerPrefs::from_stored(value)?;
    if let Some(drain) = prefs.update_drain.as_mut().filter(|drain| {
        drain.reason == SchedulerUpdateDrainReason::Auto && drain.automatic.is_none()
    }) {
        drain.automatic = legacy_override;
    }
    Ok((prefs, legacy_override))
}

/// Reading a status projection never migrates or writes configuration.
pub fn configured() -> io::Result<Option<bool>> {
    let path = gwt_core::paths::gwt_config_path();
    if !path.try_exists()? {
        return Ok(None);
    }
    Settings::load_from_path(&path)
        .map(|settings| settings.auto_apply_updates)
        .map_err(io::Error::other)
}

pub fn enabled() -> bool {
    match configured() {
        Ok(value) => value.unwrap_or(false),
        Err(error) => {
            tracing::warn!(target: "gwt::update", %error, "automatic update settings unreadable; treating as OFF");
            false
        }
    }
}

/// None initializes from all legacy projects. Some is an explicit operator
/// value and takes precedence over migration, including explicit OFF.
pub fn set(value: Option<bool>) -> io::Result<bool> {
    set_with_legacy_reset(value, None)
}

fn set_with_legacy_reset(
    value: Option<bool>,
    untrusted_project: Option<&Path>,
) -> io::Result<bool> {
    let path = gwt_core::paths::gwt_config_path();
    let lock_path = path.with_extension("update-settings.lock");
    gwt_config::home::assert_test_path(&path);
    gwt_config::home::assert_test_path(&lock_path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let _lock = gwt_core::operation_deadline::NamedFileLock::acquire(
        &lock_path,
        "automatic update settings",
    )?;
    let enabled =
        Settings::persist_auto_apply_updates(&path, |configured| match (value, configured) {
            (Some(enabled), _) | (None, Some(enabled)) => Ok(enabled),
            (None, None) => legacy_projects_enabled(untrusted_project)
                .map(|legacy| legacy.enabled)
                .map_err(|error| gwt_config::ConfigError::ParseError {
                    reason: error.to_string(),
                }),
        })
        .map_err(io::Error::other)?;
    Ok(enabled)
}

pub fn migrate() -> io::Result<bool> {
    if let Some(enabled) = configured()? {
        return Ok(enabled);
    }
    let legacy = legacy_projects_enabled(None)?;
    if legacy.skipped_unreadable && !legacy.enabled {
        // The unreadable project may hold the ON that decides this, so it
        // stays undecided until that project can be read or a save forces it.
        return Ok(false);
    }
    set(None)
}

/// A daemon can save project preferences before the application starts.
/// Migrate while the old bytes still exist so that save cannot erase an
/// explicit override or change the autonomous-mode fallback first.
pub(crate) fn migrate_before_project_save(
    path: &Path,
    recovery_without_floor: bool,
) -> io::Result<()> {
    // Custom snapshots are not part of the legacy managed-project corpus.
    if !path
        .strip_prefix(gwt_core::paths::gwt_projects_dir())
        .is_ok_and(|relative| {
            relative.components().count() == 3
                && relative.ends_with("project-state/issue-monitor.json")
        })
    {
        return Ok(());
    }
    if (path.try_exists()? || path.with_extension("committed.json").try_exists()?)
        && configured()?.is_none()
    {
        if recovery_without_floor {
            // Exclude only this untrusted project, rather than infer ON from
            // its replacement baseline. Trusted legacy ON elsewhere survives.
            set_with_legacy_reset(None, Some(path))?;
        } else {
            set(None)?;
        }
    }
    Ok(())
}

#[derive(Default)]
struct LegacyProjects {
    enabled: bool,
    skipped_unreadable: bool,
}

fn legacy_projects_enabled(untrusted_project: Option<&Path>) -> io::Result<LegacyProjects> {
    let entries = match fs::read_dir(gwt_core::paths::gwt_projects_dir()) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(LegacyProjects::default())
        }
        Err(error) => return Err(error),
    };
    let mut legacy = LegacyProjects::default();
    for entry in entries {
        let project = entry?.path();
        // Finder drops files such as .DS_Store beside the project folders.
        if !project.is_dir() {
            continue;
        }
        let path = project.join("project-state/issue-monitor.json");
        if untrusted_project == Some(path.as_path()) {
            continue;
        }
        match legacy_project_prefs(&path) {
            Ok(Some(prefs)) => {
                legacy.enabled |= prefs.auto_apply_updates.unwrap_or(prefs.autonomous_mode);
            }
            Ok(None) => {}
            // One unreadable project must not stop every settings save. It
            // counts as OFF, the side that never restarts the app unasked.
            Err(error) => {
                legacy.skipped_unreadable = true;
                tracing::warn!(
                    target: "gwt::update",
                    path = %path.display(),
                    %error,
                    "skipped an unreadable project while migrating the automatic update setting"
                );
            }
        }
    }
    Ok(legacy)
}

fn legacy_project_prefs(path: &Path) -> io::Result<Option<LegacyPrefs>> {
    let content = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return committed_legacy_project_prefs(path);
        }
        Err(error) => return Err(error),
    };
    match serde_json::from_str(&content) {
        Ok(prefs) => Ok(Some(prefs)),
        Err(error) if error.is_syntax() || error.is_eof() => committed_legacy_project_prefs(path)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, error))
            .map(Some),
        Err(error) => Err(io::Error::new(io::ErrorKind::InvalidData, error)),
    }
}

fn committed_legacy_project_prefs(path: &Path) -> io::Result<Option<LegacyPrefs>> {
    let content = match fs::read_to_string(path.with_extension("committed.json")) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let (prefs, auto_apply_updates) = decode_stored_project_prefs(&content)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok(Some(LegacyPrefs {
        autonomous_mode: prefs.autonomous_mode,
        auto_apply_updates,
    }))
}

#[cfg(test)]
mod tests {
    use std::fs;

    #[test]
    fn auto_apply_updates_migrates_legacy_on_once_and_preserves_explicit_global_off() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let projects = gwt_core::paths::gwt_projects_dir();
        for (name, prefs) in [
            ("attended", serde_json::json!({"auto_apply_updates": false})),
            ("autonomous", serde_json::json!({"autonomous_mode": true})),
        ] {
            let dir = projects.join(name).join("project-state");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("issue-monitor.json"), prefs.to_string()).unwrap();
        }
        let config_path = gwt_core::paths::gwt_config_path();
        fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        fs::write(&config_path, "# preserved comment\n[future]\nvalue = 7\n").unwrap();

        assert!(
            super::migrate().unwrap(),
            "any legacy ON migrates to global ON"
        );
        let config = fs::read_to_string(&config_path).unwrap();
        assert!(config.contains("# preserved comment") && config.contains("[future]"));
        assert_eq!(super::configured().unwrap(), Some(true));
        super::set(Some(false)).unwrap();
        assert!(
            !super::migrate().unwrap(),
            "legacy ON cannot re-enable explicit OFF"
        );
        assert_eq!(super::configured().unwrap(), Some(false));
    }

    #[test]
    fn migration_and_project_saves_skip_entries_that_are_not_readable_projects() {
        for (readable_on, migrate_first) in [(true, true), (true, false), (false, true)] {
            let home = tempfile::tempdir().unwrap();
            let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
            // The shared agent limit has its own migration, which must be done.
            crate::machine_agent_settings::ensure_migrated().unwrap();
            let projects = gwt_core::paths::gwt_projects_dir();
            let prefs_path = |name: &str| {
                let path = projects.join(name).join("project-state/issue-monitor.json");
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                path
            };
            fs::write(
                prefs_path("readable"),
                serde_json::json!({"auto_apply_updates": readable_on}).to_string(),
            )
            .unwrap();
            fs::write(prefs_path("broken"), "{").unwrap();
            fs::write(projects.join(".DS_Store"), b"finder").unwrap();
            fs::create_dir_all(projects.join("odd")).unwrap();
            fs::write(projects.join("odd/project-state"), b"a file").unwrap();

            if migrate_first {
                assert_eq!(super::migrate().unwrap(), readable_on);
            } else {
                let saved = prefs_path("saved");
                fs::write(&saved, "{}").unwrap();
                crate::scheduler::save_scheduler_prefs(
                    &saved,
                    &crate::scheduler::SchedulerPrefs::default(),
                )
                .unwrap();
            }
            // A read leaves an OFF that the unreadable project could still
            // overturn undecided; a save has to settle it.
            let undecided = migrate_first && !readable_on;
            assert_eq!(
                super::configured().unwrap(),
                (!undecided).then_some(readable_on)
            );
            assert_eq!(
                fs::read_to_string(prefs_path("broken")).unwrap(),
                "{",
                "a skipped project keeps its bytes"
            );
        }
    }

    #[test]
    fn night_hours_run_from_23_to_6_in_local_time() {
        use super::UpdateHours::{Any, Night};
        let at = |hour: u32, minute: u32| Some(hour * 60 + minute);
        for (minute, open) in [
            (at(22, 59), false),
            (at(23, 0), true),
            (at(0, 0), true),
            (at(5, 59), true),
            (at(6, 0), false),
            (at(14, 0), false),
            // An unknown time zone must not hold updates back for good.
            (None, true),
        ] {
            assert_eq!(Night.allow(minute), open, "{minute:?}");
            assert!(Any.allow(minute));
        }
        let _tz = gwt_core::test_support::ScopedEnvOverride::set("TZ", "JST-9");
        let utc = |text| gwt_core::timestamp::UtcTimestamp::parse_rfc3339(text).unwrap();
        assert!(
            Night.allow_at(utc("2026-12-26T14:00:00Z")),
            "23:00 in Japan"
        );
        assert!(
            !Night.allow_at(utc("2026-12-26T23:00:00Z")),
            "8:00 in Japan"
        );

        let mut gate = super::UpdateHoursGate::default();
        gate.learn(Night);
        assert!(!gate.just_opened(utc("2026-12-26T13:59:00Z")));
        assert!(gate.just_opened(utc("2026-12-26T14:00:00Z")));
        assert!(!gate.just_opened(utc("2026-12-26T14:01:00Z")));
        gate.learn(Any);
        assert!(!gate.just_opened(utc("2026-12-26T23:00:00Z")));
    }

    #[test]
    fn update_hours_change_only_their_own_key() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        assert_eq!(super::hours(), super::UpdateHours::Any);
        let config_path = gwt_core::paths::gwt_config_path();
        fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        fs::write(
            &config_path,
            "# preserved comment\nauto_apply_updates = true\n[future]\nvalue = 7\n",
        )
        .unwrap();
        super::set_hours(super::UpdateHours::Night).unwrap();
        assert_eq!(super::hours(), super::UpdateHours::Night);
        let config = fs::read_to_string(&config_path).unwrap();
        assert!(config.contains("# preserved comment") && config.contains("[future]"));
        assert!(super::enabled());
        fs::write(&config_path, "update_hours = \"weekends\"\n").unwrap();
        assert_eq!(
            super::hours(),
            super::UpdateHours::Any,
            "a value of a newer gwt never blocks updates"
        );
    }

    /// FR-RC8: the choice stands in for the running build, and only its own key
    /// changes.
    #[test]
    fn the_update_channel_is_chosen_without_touching_the_other_settings() {
        use gwt_core::update::UpdateChannel::{self, Rc, Stable};
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let config_path = gwt_core::paths::gwt_config_path();
        fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        fs::write(
            &config_path,
            "# preserved comment\nauto_apply_updates = true\n[future]\nvalue = 7\n",
        )
        .unwrap();
        for channel in [Rc, Stable] {
            super::set_channel(channel).unwrap();
            assert_eq!(UpdateChannel::current(), channel);
        }
        let config = fs::read_to_string(&config_path).unwrap();
        assert!(config.contains("# preserved comment") && config.contains("[future]"));
        assert!(super::enabled());
    }

    #[test]
    fn project_save_migrates_legacy_preference_before_removing_it() {
        for (legacy_override, migrated) in [(Some(false), false), (None, true)] {
            let home = tempfile::tempdir().unwrap();
            let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
            let project_root = home.path().join("repo");
            fs::create_dir_all(&project_root).unwrap();
            let path = crate::scheduler::scheduler_prefs_path_for_repo_path(&project_root);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let mut stored = serde_json::to_value(crate::scheduler::SchedulerPrefs {
                autonomous_mode: true,
                ..Default::default()
            })
            .unwrap();
            if let Some(value) = legacy_override {
                stored["auto_apply_updates"] = serde_json::json!(value);
            }
            fs::write(&path, stored.to_string()).unwrap();
            let mut prefs = crate::scheduler::load_scheduler_prefs(&path).unwrap();
            assert_eq!(super::configured().unwrap(), None, "loads stay read-only");
            let custom_path = home.path().join("custom-monitor.json");
            fs::write(&custom_path, stored.to_string()).unwrap();
            crate::scheduler::save_scheduler_prefs(&custom_path, &prefs).unwrap();
            assert_eq!(
                super::configured().unwrap(),
                None,
                "custom saves stay project-local"
            );
            prefs.enabled = true;
            if legacy_override.is_none() {
                prefs.autonomous_mode = false;
            }
            crate::scheduler::save_scheduler_prefs(&path, &prefs).unwrap();

            assert_eq!(super::configured().unwrap(), Some(migrated));
            let saved: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert!(saved.get("auto_apply_updates").is_none());
            assert!(saved["enabled"].as_bool().unwrap());
            assert_eq!(super::migrate().unwrap(), migrated);

            super::set(Some(!migrated)).unwrap();
            fs::write(&path, stored.to_string()).unwrap();
            crate::scheduler::save_scheduler_prefs(&path, &prefs).unwrap();
            assert_eq!(super::configured().unwrap(), Some(!migrated));
        }
    }

    #[test]
    fn status_reads_global_preference_and_project_drain_without_writes() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let project_root = home.path().join("repo");
        fs::create_dir_all(&project_root).unwrap();
        let prefs_path = crate::scheduler::scheduler_prefs_path_for_repo_path(&project_root);
        let mut monitor =
            crate::scheduler::SchedulerState::new(crate::scheduler::SchedulerConfig {
                enabled: true,
                ..Default::default()
            });
        monitor.set_update_drain_with_origin(
            crate::scheduler::SchedulerUpdateDrainReason::Auto,
            "9.110.0",
            "2026-10-05T19:10:00Z",
            Some(true),
        );
        crate::scheduler::save_scheduler_prefs(&prefs_path, &monitor.prefs()).unwrap();
        let before = fs::read(&prefs_path).unwrap();
        gwt_core::update::log_update_event(
            "pending_waiting",
            &[
                ("project_root", project_root.to_str().unwrap()),
                ("version", "9.110.0"),
                ("observed_at", "2026-10-05T19:11:00Z"),
                (
                    "reason",
                    r#"[{"kind":"pending_acquire_claim","issue_number":4271}]"#,
                ),
            ],
        );

        let status = super::status(&project_root).unwrap();
        assert_eq!(status.auto_apply_updates, None);
        assert!(!status.auto_apply_updates_effective);
        let mut expected_drain = monitor.prefs().update_drain.unwrap();
        expected_drain.blocking =
            vec![crate::update_drain::UpdateBlocker::PendingAcquireClaim { issue_number: 4271 }];
        assert_eq!(status.update_drain, Some(expected_drain));
        assert!(!gwt_core::paths::gwt_config_path().exists());
        assert_eq!(fs::read(&prefs_path).unwrap(), before);
        assert_eq!(status.last_apply_result, None);

        // Issue #7248: Settings status carries the last settled apply.
        let failure = gwt_core::update::UpdateApplyResult {
            outcome: gwt_core::update::UpdateApplyOutcome::Failure,
            from_version: "9.109.0".into(),
            to_version: "9.110.0".into(),
            observed_version: "9.109.0".into(),
            attempt: 2,
            recorded_at: "2026-10-05T19:12:00Z".into(),
            message: Some("version mismatch".into()),
            notify_on_gui_startup: false,
            target_exe: None,
        };
        gwt_core::update::persist_update_apply_result(&failure).unwrap();
        let status = super::status(&project_root).unwrap();
        assert_eq!(status.last_apply_result, Some(failure));

        super::set(Some(true)).unwrap();
        let status = super::status(&project_root).unwrap();
        assert_eq!(status.auto_apply_updates, Some(true));
        assert!(status.auto_apply_updates_effective);
        super::set(Some(false)).unwrap();
        let status = super::status(&project_root).unwrap();
        assert_eq!(status.auto_apply_updates, Some(false));
        assert!(!status.auto_apply_updates_effective);

        let payload = home.path().join("staged-gwt");
        fs::write(&payload, b"staged payload").unwrap();
        let mut prefs = monitor.prefs();
        for (enabled, deferred) in [(false, false), (true, true)] {
            prefs.enabled = enabled;
            crate::scheduler::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
            gwt_core::update::persist_pending_update_manifest(
                &gwt_core::update::PendingUpdateManifest {
                    version: "9.110.0".into(),
                    asset_url: "https://example.invalid/update".into(),
                    payload: gwt_core::update::PreparedPayload::PortableBinary {
                        path: payload.clone(),
                    },
                    downloaded_at: "2026-10-05T19:10:00Z".into(),
                    origin: gwt_core::update::PendingUpdateOrigin::Automatic,
                    auto_apply_deferred: deferred,
                    target_exe: None,
                },
            )
            .unwrap();
            let before = fs::read(&prefs_path).unwrap();
            assert!(super::status(&project_root).unwrap().update_drain.is_none(),
                "inactive automatic drain must not appear pending (enabled={enabled}, deferred={deferred})");
            assert_eq!(
                fs::read(&prefs_path).unwrap(),
                before,
                "status must preserve raw prefs"
            );
            assert_eq!(
                crate::scheduler::load_scheduler_prefs(&prefs_path)
                    .unwrap()
                    .update_drain,
                prefs.update_drain
            );
        }
    }

    // SPEC release-notes-window AC-037.
    #[test]
    fn staged_update_promises_the_next_start_only_for_a_release_the_user_put_off() {
        use gwt_core::update::PendingUpdateOrigin::{Automatic, ManualLater};
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        assert_eq!(super::staged_update(), None);
        let payload = home.path().join("staged-gwt");
        fs::write(&payload, b"staged payload").unwrap();
        let this = std::env::current_exe().ok();
        let other = Some(home.path().join("another-gwt"));
        for (version, origin, deferred, target, expected) in [
            ("999.0.0", ManualLater, false, &this, Some(true)),
            ("999.0.0", Automatic, false, &this, Some(false)),
            ("999.0.0", ManualLater, true, &this, Some(false)),
            ("0.0.1", ManualLater, false, &this, Some(false)),
            ("999.0.0", ManualLater, false, &None, Some(false)),
            ("999.0.0", ManualLater, false, &other, None),
        ] {
            // Staging the same version again keeps its origin and hold.
            gwt_core::update::clear_pending_update_manifest().unwrap();
            gwt_core::update::persist_pending_update_manifest(
                &gwt_core::update::PendingUpdateManifest {
                    version: version.into(),
                    asset_url: "https://example.invalid/update".into(),
                    payload: gwt_core::update::PreparedPayload::PortableBinary {
                        path: payload.clone(),
                    },
                    downloaded_at: "2026-12-25T00:00:00Z".into(),
                    origin,
                    auto_apply_deferred: deferred,
                    target_exe: target.clone(),
                },
            )
            .unwrap();
            let staged = super::staged_update();
            assert_eq!(
                staged.as_ref().map(|staged| staged.applies_on_next_start),
                expected,
                "{version} {origin:?} deferred={deferred} target={target:?}"
            );
            assert!(staged.is_none_or(|staged| staged.version == version));
        }
    }

    #[cfg(unix)]
    #[test]
    fn escaping_update_settings_paths_are_rejected_before_lock_creation() {
        let outside = std::path::Path::new("/__gwt_protected_test_home__/update-settings.toml");
        assert!(!outside.parent().unwrap().exists());
        for filename in ["config.toml", "config.update-settings.lock"] {
            let home = tempfile::tempdir().unwrap();
            let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
            let directory = home.path().join(".gwt");
            std::fs::create_dir_all(&directory).unwrap();
            std::os::unix::fs::symlink(outside, directory.join(filename)).unwrap();
            assert!(std::panic::catch_unwind(|| super::set(Some(true))).is_err());
            if filename == "config.toml" {
                assert!(!directory.join("config.update-settings.lock").exists());
            } else {
                assert!(!directory.join("config.toml").exists());
            }
        }
    }

    #[test]
    fn auto_apply_updates_global_setter_and_snapshot_use_scoped_home() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let path = gwt_core::paths::gwt_config_path();
        assert_eq!(path, home.path().join(".gwt/config.toml"));
        assert_eq!(super::configured().unwrap(), None);
        super::set(Some(true)).unwrap();
        assert_eq!(super::configured().unwrap(), Some(true));
        assert!(matches!(
            crate::system_settings::get_event(&path),
            crate::protocol::BackendEvent::SystemSettings {
                auto_apply_updates: true,
                ..
            }
        ));
    }
}
