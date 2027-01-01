//! Self-update support via GitHub Releases.
//!
//! This module implements:
//! - Update discovery via GitHub Releases (latest)
//! - TTL-based local cache to avoid repeated API calls
//! - User-approved apply flow:
//!   - Portable payload (tar.gz/zip) => extract and replace the running executable, then restart
//!   - Installer payload (.dmg/.pkg/.msi) => run installer with privileges/UAC, then restart
//! - Internal helper modes (`__internal`) to safely apply updates after the parent process exits

use crate::process_executor::{
    ExecutionMode, ProcessExecutor, ProcessRequest, SystemProcessExecutor,
};
use crate::timestamp::UtcTimestamp;
use flate2::read::GzDecoder;
use reqwest::blocking::Client;
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION, USER_AGENT};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

mod http_date;
#[cfg(target_os = "windows")]
mod windows_msi;

pub fn is_ci() -> bool {
    crate::env::var("CI")
        .map(|v| v.eq_ignore_ascii_case("true") || v == "1")
        .unwrap_or(false)
}

const DEFAULT_OWNER: &str = "akiojin";
const DEFAULT_REPO: &str = "gwt";
const DEFAULT_TTL: Duration = Duration::from_secs(60 * 60 * 24);
const DEFAULT_API_BASE_URL: &str = "https://api.github.com";
const DOCKER_LINUX_PRIMARY_BINARY_NAME: &str = "gwt";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a payload download may go without receiving anything. The whole
/// transfer has no limit: its length depends on the connection, not on health.
const DOWNLOAD_STALL_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UpdateCacheFile {
    checked_at: UtcTimestamp,
    latest_version: Option<String>,
    release_url: Option<String>,
    #[serde(default)]
    portable_asset_url: Option<String>,
    #[serde(default)]
    installer_asset_url: Option<String>,
    /// Legacy cache field (used by older versions).
    #[serde(default)]
    asset_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
/// Current update state exposed to the UI.
pub enum UpdateState {
    /// No update is available (or not yet checked).
    UpToDate {
        /// When the last update check completed (if known).
        #[serde(skip_serializing_if = "Option::is_none")]
        checked_at: Option<UtcTimestamp>,
    },
    /// A newer version is available on GitHub Releases.
    Available {
        /// Current running version.
        current: String,
        /// Latest available version.
        latest: String,
        /// Release page URL.
        release_url: String,
        /// Preferred payload URL for this platform/install, if present.
        #[serde(skip_serializing_if = "Option::is_none")]
        asset_url: Option<String>,
        /// When this update was last checked.
        checked_at: UtcTimestamp,
    },
    /// Update check or apply failed (best-effort; the app should keep running).
    Failed {
        /// Human-readable failure message.
        message: String,
        /// When the failure was recorded.
        failed_at: UtcTimestamp,
        /// Server-directed retry deadline; absent for ordinary failures.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_at: Option<UtcTimestamp>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestartArgsFile {
    pub args: Vec<String>,
    #[serde(default)]
    pub cwd: String,
    /// Automatic apply forbids prompting for administrator credentials.
    #[serde(default = "default_allow_elevation")]
    pub allow_elevation: bool,
}

fn default_allow_elevation() -> bool {
    true
}

#[derive(Debug, Deserialize, Clone)]
struct GitHubRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
    /// Only the release list carries drafts (to an authenticated caller).
    #[serde(default)]
    draft: bool,
}

/// Which releases the update check may offer (Issue #8213, FR-RC1).
///
/// `Stable` asks GitHub for the latest release, which never is a prerelease.
/// `Rc` reads the release list and offers the newest published version,
/// prerelease or not, so an RC build moves to the next RC and to the formal
/// release promoted from it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Rc,
}

impl UpdateChannel {
    /// `update_channel` in `config.toml` wins. Without it a build follows the
    /// channel it came from: a prerelease build stays on RC, a formal build
    /// stays on formal releases. An unknown value is ignored rather than
    /// moving the installation to a channel the operator did not name.
    pub fn resolve(configured: Option<&str>, current: &Version) -> Self {
        match configured.map(str::trim) {
            Some("rc") => Self::Rc,
            Some("stable") => Self::Stable,
            _ if current.pre.is_empty() => Self::Stable,
            _ => Self::Rc,
        }
    }

    /// The channel this gwt follows now.
    pub fn current() -> Self {
        Self::resolve(configured_update_channel().as_deref(), &running_version())
    }

    pub fn as_setting(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Rc => "rc",
        }
    }

    /// Whether `version` may be offered. A prerelease is only for `Rc`.
    pub fn offers(self, version: &str) -> bool {
        self == Self::Rc || parse_tag_version(version).is_none_or(|version| version.pre.is_empty())
    }
}

fn running_version() -> Version {
    Version::parse(&effective_current_version()).unwrap_or_else(|_| Version::new(0, 0, 0))
}

/// Settings that exist but cannot be read may name a channel. Formal releases
/// are the choice that never moves the installation to one it did not name.
fn configured_update_channel() -> Option<String> {
    let path = crate::paths::gwt_config_path();
    if !path.try_exists().unwrap_or(false) {
        return None;
    }
    match gwt_config::Settings::load_from_path(&path) {
        Ok(settings) => settings.update_channel,
        Err(_) => Some("stable".to_string()),
    }
}

/// The newest published version in a release list. Drafts and tags that are
/// not versions are skipped.
fn newest_published_release(releases: Vec<GitHubRelease>) -> Option<GitHubRelease> {
    releases
        .into_iter()
        .filter(|release| !release.draft)
        .filter_map(|release| parse_tag_version(&release.tag_name).map(|v| (v, release)))
        .max_by(|(left, _), (right, _)| left.cmp(right))
        .map(|(_, release)| release)
}

#[derive(Debug, Deserialize, Clone)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    digest: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstallerKind {
    MacDmg,
    MacPkg,
    WindowsMsi,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PreparedPayload {
    PortableBinary { path: PathBuf },
    Installer { path: PathBuf, kind: InstallerKind },
}

/// Who staged the payload. Missing legacy values retain manual Later behavior.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingUpdateOrigin {
    #[default]
    ManualLater,
    Automatic,
}

/// SPEC-2041 Phase 19 (FR-056/059/062): on-disk manifest pointing at a
/// download that is ready to apply but has not been committed (helper-spawn +
/// exit) yet. Written when the user defers the apply with `Later` and read by
/// the bootstrap path on the next gwt launch so the new version takes effect
/// transparently.
///
/// The manifest lives at `~/.gwt/pending-update/manifest.json` and is the
/// single source of truth for "is there a pending apply". Removing the file
/// (e.g. after the apply succeeds, or because the manifest is stale) is how
/// the flow returns to the regular polling loop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingUpdateManifest {
    /// Target version (without the leading `v`).
    pub version: String,
    /// Source release URL the asset was downloaded from.
    pub asset_url: String,
    /// Prepared payload on disk (extracted binary or installer file).
    pub payload: PreparedPayload,
    /// RFC3339 timestamp of when the download finished.
    pub downloaded_at: String,
    #[serde(default)]
    pub origin: PendingUpdateOrigin,
    /// Explicit host-wide hold on automatic apply of this staged version.
    /// The payload stays available for a manual apply. Older manifests keep
    /// their existing automatic-apply behavior.
    #[serde(default)]
    pub auto_apply_deferred: bool,
    /// Executable that staged this payload and that applying it replaces
    /// (Issue #8213, FR-RC3). A launch of any other executable neither
    /// applies nor discards the payload. Manifests written before the field
    /// existed carry no target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_exe: Option<PathBuf>,
}

/// How a staged payload relates to the executable that is starting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingUpdateTarget {
    /// Staged for this executable.
    ThisExecutable,
    /// Staged for another executable; this launch leaves it alone.
    AnotherExecutable,
    /// Written before targets were recorded; never applied at startup.
    Unrecorded,
}

/// Whether a record names another gwt install than the running one. `gwt` and
/// `gwtd` of one install sit in one directory and update together, so the
/// directory decides. A record without an owner, or an unknown running
/// executable, is not another's.
fn belongs_to_another_install(owner: Option<&Path>) -> bool {
    let directory = |exe: &Path| {
        let exe = fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
        exe.parent().map(Path::to_path_buf)
    };
    owner
        .zip(std::env::current_exe().ok().as_deref())
        .is_some_and(|(owner, current)| directory(owner) != directory(current))
}

impl PendingUpdateManifest {
    /// Whether another gwt of this computer downloaded it and applies it.
    pub fn is_of_another_install(&self) -> bool {
        belongs_to_another_install(self.target_exe.as_deref())
    }

    pub fn target_for(&self, exe: &Path) -> PendingUpdateTarget {
        let resolve = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        match self.target_exe.as_deref() {
            None => PendingUpdateTarget::Unrecorded,
            Some(target) if resolve(target) == resolve(exe) => PendingUpdateTarget::ThisExecutable,
            Some(_) => PendingUpdateTarget::AnotherExecutable,
        }
    }

    /// Explicit operator defer wins over either staging origin. Only automatic
    /// payloads depend on current Auto-apply/Autonomous and elevation policy.
    pub fn permits_startup_apply(&self, automatic_enabled: bool, requires_elevation: bool) -> bool {
        !self.auto_apply_deferred
            && (self.origin == PendingUpdateOrigin::ManualLater
                || (automatic_enabled && !requires_elevation))
    }
}

/// `~/.gwt/pending-update/`. Created on demand by
/// [`persist_pending_update_manifest`].
pub fn pending_update_dir() -> PathBuf {
    crate::paths::gwt_home().join("pending-update")
}

/// `~/.gwt/pending-update/manifest.json`. Single source of truth for "is there
/// a pending apply ready for the next launch".
pub fn pending_update_manifest_path() -> PathBuf {
    pending_update_dir().join("manifest.json")
}

/// SPEC-2041 Phase 19 (FR-059): atomically write the manifest. Callers should
/// invoke this after `Later` so the next launch sees the pending payload.
pub fn persist_pending_update_manifest(manifest: &PendingUpdateManifest) -> Result<(), String> {
    persist_pending_update_manifest_in(&pending_update_dir(), manifest)
}

/// Test-friendly variant: write the manifest into an explicit directory. The
/// production path uses [`persist_pending_update_manifest`] which targets
/// [`pending_update_dir`]. Staging workers wait for brief manifest mutations
/// rather than reporting a completed download as failed. Restaging the same
/// valid pending version preserves its explicit automatic-apply defer.
pub fn persist_pending_update_manifest_in(
    dir: &Path,
    manifest: &PendingUpdateManifest,
) -> Result<(), String> {
    let _lock = wait_for_pending_update_manifest_lock(dir)?;
    let mut staged = manifest.clone();
    if let Some(current) =
        load_pending_update_manifest_in(dir).filter(|current| current.version == staged.version)
    {
        staged.auto_apply_deferred |= current.auto_apply_deferred;
        if current.origin == PendingUpdateOrigin::ManualLater {
            staged.origin = PendingUpdateOrigin::ManualLater;
        }
    }
    write_pending_update_manifest_in(dir, &staged)
}

/// An explicit Later action turns an automatic download into a manual pending
/// apply. Keep the independent operator defer intact.
pub fn mark_pending_update_manual_later() -> Result<(), String> {
    let dir = pending_update_dir();
    let _lock = pending_update_manifest_lock(&dir)?;
    let mut manifest = load_pending_update_manifest_in(&dir).ok_or_else(|| {
        "Pending update manifest is missing; download did not persist.".to_string()
    })?;
    manifest.origin = PendingUpdateOrigin::ManualLater;
    write_pending_update_manifest_in(&dir, &manifest)
}

/// Releases the manifest lock at the end of its critical section, even when
/// a concurrent fork retains an inherited descriptor until exec.
pub struct PendingUpdateManifestLock {
    file: fs::File,
}

impl Drop for PendingUpdateManifestLock {
    fn drop(&mut self) {
        // Closing only this File leaves flock held by inherited/duplicated
        // descriptors. Explicit unlock releases the shared lock immediately.
        let _ = fs2::FileExt::unlock(&self.file);
    }
}

/// Acquire without waiting for a concurrent manifest writer. Defer, cleanup,
/// and apply-start callers fail closed when busy. Apply-start callers retain
/// the guard through the authoritative check and resume marker publication,
/// then release it before cleanup acquires the lock again.
pub fn pending_update_manifest_lock(dir: &Path) -> Result<PendingUpdateManifestLock, String> {
    let lock = open_pending_update_manifest_lock(dir)?;
    fs2::FileExt::try_lock_exclusive(&lock)
        .map_err(|e| format!("Pending-update manifest is busy or cannot be locked: {e}"))?;
    Ok(PendingUpdateManifestLock { file: lock })
}

fn wait_for_pending_update_manifest_lock(dir: &Path) -> Result<PendingUpdateManifestLock, String> {
    let lock = open_pending_update_manifest_lock(dir)?;
    fs2::FileExt::lock_exclusive(&lock)
        .map_err(|e| format!("Failed to lock pending-update manifest: {e}"))?;
    Ok(PendingUpdateManifestLock { file: lock })
}

fn open_pending_update_manifest_lock(dir: &Path) -> Result<fs::File, String> {
    gwt_config::home::assert_test_path(&dir.join("manifest.json"));
    gwt_config::home::assert_test_path(&dir.join("manifest.lock"));
    fs::create_dir_all(dir).map_err(|e| format!("Failed to create pending-update dir: {e}"))?;
    fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("manifest.lock"))
        .map_err(|e| format!("Failed to open pending-update manifest lock: {e}"))
}

fn write_pending_update_manifest_in(
    dir: &Path,
    manifest: &PendingUpdateManifest,
) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(manifest)
        .map_err(|e| format!("Failed to serialize pending manifest: {e}"))?;
    crate::atomic_file::write_atomic(&dir.join("manifest.json"), &json)
        .map_err(|e| format!("Failed to commit pending manifest: {e}"))
}

/// Explicitly defer automatic apply of one staged version without removing
/// its payload. An already committed apply is irreversible.
pub fn defer_pending_update(version: &str) -> Result<PendingUpdateManifest, String> {
    let dir = pending_update_dir();
    let _lock = pending_update_manifest_lock(&dir)?;
    if load_update_resume_marker().is_some_and(|marker| marker.to_version == version) {
        return Err(format!(
            "Update v{version} apply has already started; it cannot be deferred."
        ));
    }
    defer_pending_update_unlocked_in(&dir, version)
}

/// Test-friendly variant of [`defer_pending_update`]. Stage and defer share
/// the same lock so a stale caller cannot overwrite a newly staged version.
pub fn defer_pending_update_in(dir: &Path, version: &str) -> Result<PendingUpdateManifest, String> {
    let _lock = pending_update_manifest_lock(dir)?;
    defer_pending_update_unlocked_in(dir, version)
}

fn defer_pending_update_unlocked_in(
    dir: &Path,
    version: &str,
) -> Result<PendingUpdateManifest, String> {
    let mut manifest = load_pending_update_manifest_in(dir)
        .ok_or_else(|| "No pending update with a valid payload is staged.".to_string())?;
    if manifest.version != version {
        return Err(format!(
            "Pending update is v{}; refusing to defer requested version v{version}.",
            manifest.version,
        ));
    }
    if !manifest.auto_apply_deferred {
        manifest.auto_apply_deferred = true;
        write_pending_update_manifest_in(dir, &manifest)?;
    }
    Ok(manifest)
}

/// An explicit "apply after agents finish" replaces an earlier operator defer.
pub fn resume_pending_update(version: &str) -> Result<PendingUpdateManifest, String> {
    resume_pending_update_in(&pending_update_dir(), version)
}

pub fn resume_pending_update_in(
    dir: &Path,
    version: &str,
) -> Result<PendingUpdateManifest, String> {
    let _lock = pending_update_manifest_lock(dir)?;
    let mut manifest = load_pending_update_manifest_in(dir)
        .ok_or_else(|| "No pending update with a valid payload is staged.".to_string())?;
    if manifest.version != version {
        return Err("Pending update changed; reopen the update confirmation.".into());
    }
    manifest.auto_apply_deferred = false;
    write_pending_update_manifest_in(dir, &manifest)?;
    Ok(manifest)
}

/// SPEC-2041 Phase 19 (FR-062): load the manifest if it exists. Returns `None`
/// when the file is absent, malformed, or the referenced payload no longer
/// exists on disk (so callers don't have to repeat that check).
pub fn load_pending_update_manifest() -> Option<PendingUpdateManifest> {
    load_pending_update_manifest_in(&pending_update_dir())
}

/// Test-friendly variant: load from an explicit directory.
pub fn load_pending_update_manifest_in(dir: &Path) -> Option<PendingUpdateManifest> {
    let path = dir.join("manifest.json");
    let bytes = fs::read(&path).ok()?;
    let manifest: PendingUpdateManifest = serde_json::from_slice(&bytes).ok()?;
    let payload_path = match &manifest.payload {
        PreparedPayload::PortableBinary { path } | PreparedPayload::Installer { path, .. } => path,
    };
    if !payload_path.exists() {
        return None;
    }
    Some(manifest)
}

/// Best-effort: remove the manifest. Failures are silently ignored because
/// this is called from cleanup paths (post-apply, post-stale-detect) where
/// retrying is not useful.
pub fn clear_pending_update_manifest() -> Result<(), String> {
    clear_pending_update_manifest_in(&pending_update_dir())
}

/// Test-friendly variant: clear from an explicit directory.
pub fn clear_pending_update_manifest_in(dir: &Path) -> Result<(), String> {
    if !dir.exists() {
        return Ok(());
    }
    let _lock = pending_update_manifest_lock(dir)?;
    let path = dir.join("manifest.json");
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("Failed to remove pending manifest: {err}")),
    }
}

/// Remove only the manifest a cleanup caller actually observed. The shared
/// lock makes a newer stage or defer take precedence over a stale snapshot.
pub fn clear_pending_update_manifest_if_unchanged_in(
    dir: &Path,
    expected: &PendingUpdateManifest,
) -> Result<bool, String> {
    if !dir.exists() {
        return Ok(false);
    }
    let _lock = pending_update_manifest_lock(dir)?;
    if load_pending_update_manifest_in(dir).as_ref() != Some(expected) {
        return Ok(false);
    }
    fs::remove_file(dir.join("manifest.json"))
        .map(|()| true)
        .map_err(|err| format!("Failed to remove pending manifest: {err}"))
}

/// A failed apply is terminal. Discard only its own staged release, keeping
/// any replacement published by another window. Never delete arbitrary payload
/// paths from the manifest; downloads live in the versioned managed directory.
pub fn discard_failed_pending_update(version: &str) -> Result<(), String> {
    let version =
        parse_tag_version(version).ok_or_else(|| "Invalid failed update version".to_string())?;
    let pending_dir = pending_update_dir();
    let _lock = pending_update_manifest_lock(&pending_dir)?;
    let manifest = fs::read(pending_dir.join("manifest.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<PendingUpdateManifest>(&bytes).ok());
    if manifest
        .is_some_and(|manifest| parse_tag_version(&manifest.version) == Some(version.clone()))
    {
        fs::remove_file(pending_dir.join("manifest.json"))
            .map_err(|err| format!("Failed to remove failed pending manifest: {err}"))?;
    }
    let directory = crate::paths::gwt_updates_dir().join(format!("v{version}"));
    gwt_config::home::assert_test_path(&directory);
    match fs::remove_dir_all(directory) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("Failed to remove failed staged update: {err}")),
    }
}

/// Issue #4038 (AC-3): one project the GUI had open when the update apply
/// began. `update_drain` records whether Issues of that project
/// was holding new launches (#4037) so the post-restart bootstrap can release
/// exactly the holds the apply created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateResumeProject {
    pub hash: String,
    #[serde(default)]
    pub update_drain: bool,
}

/// What the application was doing right before it quit to apply an update,
/// written to `~/.gwt/update-resume/marker.json` before the helper is spawned
/// and consumed by the next bootstrap. Its presence is the only
/// signal that a launch is the tail of an apply rather than a cold start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateResumeMarker {
    /// Version that wrote the marker.
    pub from_version: String,
    /// Version the helper was asked to install (without the leading `v`).
    pub to_version: String,
    /// RFC3339 timestamp of when the apply started.
    pub started_at: String,
    /// Argv (without `argv[0]`) of the quitting process, for diagnostics.
    #[serde(default)]
    pub restart_args: Vec<String>,
    /// Projects open at apply time.
    #[serde(default)]
    pub projects: Vec<UpdateResumeProject>,
    /// How many restarts have tried to settle this marker (starts at 1).
    #[serde(default = "default_update_resume_attempt")]
    pub attempt: u32,
    /// The CLI parent during handoff, then the helper until the payload is applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_pid: Option<u32>,
    /// Executable that started this apply (Issue #8211). Two gwt installs
    /// under one HOME share this file, so a launch of the other install must
    /// not settle it. Absent in markers of older versions and where the
    /// installer moves the executable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_exe: Option<PathBuf>,
    /// The installer finished but Windows keeps the old files until it is
    /// restarted (FR-108). Until then the old version is no failed update.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub os_restart_required: bool,
}

/// The helper starts within seconds of the marker. A process under its id that
/// started later than this is another one: the OS reuses process ids.
const UPDATE_HELPER_START_SLACK_SECS: i64 = 60 * 60;

/// How long an apply started by another install is left for that install to
/// settle. After that it counts as abandoned.
const FOREIGN_UPDATE_RESUME_GRACE_SECS: i64 = 60 * 60;

impl UpdateResumeMarker {
    fn helper_is_running(&self) -> bool {
        let Some(pid) = self.helper_pid else {
            return false;
        };
        SystemProcessExecutor
            .run(process_probe_request(pid, cfg!(windows)))
            .map_or(true, |output| output.success)
            && !self.pid_started_after_the_apply(pid)
    }

    fn pid_started_after_the_apply(&self, pid: u32) -> bool {
        let applied_at = UtcTimestamp::parse_rfc3339(&self.started_at)
            .map(|at| at.whole_seconds_since(UtcTimestamp::UNIX_EPOCH));
        let process_started_at = process_started_at(pid).and_then(|at| i64::try_from(at).ok());
        applied_at
            .zip(process_started_at)
            .is_some_and(|(applied, started)| started > applied + UPDATE_HELPER_START_SLACK_SECS)
    }

    /// Whether the operating system still has to restart. An unknown start
    /// time counts as a restart, or the update would never settle.
    fn awaits_os_restart(&self, os_started_at: Option<u64>) -> bool {
        self.os_restart_required
            && UtcTimestamp::parse_rfc3339(&self.started_at)
                .map(|at| at.whole_seconds_since(UtcTimestamp::UNIX_EPOCH))
                .zip(os_started_at.and_then(|at| i64::try_from(at).ok()))
                .is_some_and(|(applied, os_started)| os_started <= applied)
    }

    fn started_by_another_install(&self) -> bool {
        belongs_to_another_install(self.target_exe.as_deref())
    }

    fn abandoned_by_another_install(&self, now: UtcTimestamp) -> bool {
        self.started_by_another_install()
            && UtcTimestamp::parse_rfc3339(&self.started_at).is_none_or(|started| {
                now.whole_seconds_since(started) >= FOREIGN_UPDATE_RESUME_GRACE_SECS
            })
    }
}

/// The executable a new resume marker belongs to. A legacy Windows install
/// moves to the per-user location while it updates, so the restarted
/// executable has another path and the marker names none.
pub fn update_resume_target() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .filter(|exe| !(cfg!(windows) && is_windows_legacy_program_files_executable(exe)))
}

/// Whether an apply is still waiting for its restart, so another one must not
/// start. An abandoned apply of another install blocks nobody.
pub fn update_awaits_restart(now: UtcTimestamp) -> bool {
    load_update_resume_marker().is_some_and(|marker| !marker.abandoned_by_another_install(now))
}

/// The update of this install that is complete once the operating system
/// restarts (FR-108).
pub fn update_awaiting_os_restart() -> Option<UpdateResumeMarker> {
    load_update_resume_marker().filter(|marker| {
        marker.os_restart_required
            && !marker.started_by_another_install()
            && marker.awaits_os_restart(os_started_at())
    })
}

/// What the person has to do for [`update_awaiting_os_restart`].
pub fn os_restart_notice(version: &str) -> String {
    format!("gwt v{version} is installed. Restart Windows to start using it.")
}

/// The installer asked for a restart of Windows: say so in the marker of the
/// apply it belongs to.
#[cfg(any(test, target_os = "windows"))]
fn record_os_restart_required(target_exe: &Path) -> Result<(), String> {
    let _lock = wait_for_pending_update_manifest_lock(&pending_update_dir())?;
    let Some(mut marker) = load_update_resume_marker().filter(|marker| {
        marker
            .target_exe
            .as_deref()
            .is_none_or(|owner| owner == target_exe)
    }) else {
        return Ok(());
    };
    marker.os_restart_required = true;
    persist_update_resume_marker(&marker)?;
    log_update_event("os_restart_required", &[("version", &marker.to_version)]);
    Ok(())
}

/// When the operating system started, in Unix seconds.
fn os_started_at() -> Option<u64> {
    sysinfo::System::boot_time().ok().filter(|at| *at > 0)
}

/// Wall-clock start of a live process, in Unix seconds.
fn process_started_at(pid: u32) -> Option<u64> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

    let pid = Pid::from_u32(pid);
    let mut system = System::new().ok()?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing(),
    );
    system
        .process(pid)
        .map(sysinfo::Process::start_time)
        .filter(|started| *started > 0)
}

fn default_update_resume_attempt() -> u32 {
    1
}

/// `~/.gwt/update-resume/`.
pub fn update_resume_dir() -> PathBuf {
    crate::paths::gwt_home().join("update-resume")
}

/// Atomically write the resume marker.
pub fn persist_update_resume_marker(marker: &UpdateResumeMarker) -> Result<(), String> {
    persist_update_resume_marker_in(&update_resume_dir(), marker)
}

/// Test-friendly variant of [`persist_update_resume_marker`].
pub fn persist_update_resume_marker_in(
    dir: &Path,
    marker: &UpdateResumeMarker,
) -> Result<(), String> {
    write_json_atomically(dir, "marker.json", marker, "update resume marker")
}

/// Load the resume marker, or `None` when absent or malformed.
pub fn load_update_resume_marker() -> Option<UpdateResumeMarker> {
    load_update_resume_marker_in(&update_resume_dir())
}

/// Test-friendly variant of [`load_update_resume_marker`].
pub fn load_update_resume_marker_in(dir: &Path) -> Option<UpdateResumeMarker> {
    let bytes = fs::read(dir.join("marker.json")).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Remove the resume marker. A missing marker is not an error.
pub fn clear_update_resume_marker() -> Result<(), String> {
    clear_update_resume_marker_in(&update_resume_dir())
}

/// Test-friendly variant of [`clear_update_resume_marker`].
pub fn clear_update_resume_marker_in(dir: &Path) -> Result<(), String> {
    gwt_config::home::assert_test_path(&dir.join("marker.json"));
    match fs::remove_file(dir.join("marker.json")) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("Failed to remove update resume marker: {err}")),
    }
}

/// Issue #4038 (AC-4 / AC-5): whether the restart that consumed a resume
/// marker actually runs the requested version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateApplyOutcome {
    Success,
    Failure,
}

/// Issue #4038 (AC-4 / AC-5): durable record of the last apply, written to
/// `~/.gwt/updates/apply-result.json` by the bootstrap that settles a resume
/// marker. Overwritten by each settle; a plain launch never touches it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateApplyResult {
    pub outcome: UpdateApplyOutcome,
    pub from_version: String,
    pub to_version: String,
    /// `CARGO_PKG_VERSION` of the binary that recorded the result.
    pub observed_version: String,
    /// The marker's attempt counter at settle time.
    pub attempt: u32,
    /// RFC3339 timestamp of the settle.
    pub recorded_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The CLI settled the marker before the GUI could report the outcome.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notify_on_gui_startup: bool,
    /// Executable whose apply this is (Issue #8211).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_exe: Option<PathBuf>,
}

impl UpdateApplyResult {
    pub fn notice(&self) -> String {
        match self.outcome {
            UpdateApplyOutcome::Success => format!("Updated to v{}", self.to_version),
            UpdateApplyOutcome::Failure => format!(
                "Update to v{} failed: still running v{} (attempt {}). Click the version label to open Release Notes and retry.",
                self.to_version, self.observed_version, self.attempt
            ),
        }
    }
}

/// `~/.gwt/updates/apply-result.json`.
pub fn update_apply_result_path() -> PathBuf {
    crate::paths::gwt_updates_dir().join("apply-result.json")
}

/// Atomically write the apply result.
pub fn persist_update_apply_result(result: &UpdateApplyResult) -> Result<(), String> {
    persist_update_apply_result_in(&crate::paths::gwt_updates_dir(), result)
}

/// Test-friendly variant of [`persist_update_apply_result`].
pub fn persist_update_apply_result_in(
    dir: &Path,
    result: &UpdateApplyResult,
) -> Result<(), String> {
    // Read before the result is replaced: a history that does not exist yet
    // starts with the result an earlier version of gwt left.
    let history = load_update_history_in(dir);
    write_json_atomically(dir, "apply-result.json", result, "update apply result")?;
    record_update_history(dir, history, result);
    Ok(())
}

const UPDATE_HISTORY_FILE: &str = "apply-history.json";
const UPDATE_HISTORY_LIMIT: usize = 200;

/// Every settled update of this computer, oldest first
/// (release-notes-window FR-036).
pub fn load_update_history_in(dir: &Path) -> Result<Vec<UpdateApplyResult>, String> {
    let path = dir.join(UPDATE_HISTORY_FILE);
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| format!("Failed to read update history: {error}")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(load_update_apply_result_in(dir).into_iter().collect())
        }
        Err(error) => Err(format!("Failed to read update history: {error}")),
    }
}

/// The newest `limit` updates of this install, newest first.
pub fn load_own_update_history(limit: usize) -> Vec<UpdateApplyResult> {
    let history =
        load_update_history_in(&crate::paths::gwt_updates_dir()).unwrap_or_else(|error| {
            tracing::warn!(target: "gwt::update", %error, "update history unavailable");
            Vec::new()
        });
    history
        .into_iter()
        .rev()
        .filter(|entry| !belongs_to_another_install(entry.target_exe.as_deref()))
        .take(limit)
        .collect()
}

/// Records a download that failed, so nothing was applied.
pub fn record_update_download_failure(version: &str, reason: &str) {
    let current = effective_current_version();
    let dir = crate::paths::gwt_updates_dir();
    record_update_history(
        &dir,
        load_update_history_in(&dir),
        &UpdateApplyResult {
            outcome: UpdateApplyOutcome::Failure,
            from_version: current.clone(),
            to_version: version.trim().trim_start_matches('v').to_string(),
            observed_version: current,
            attempt: 1,
            recorded_at: UtcTimestamp::now().to_rfc3339(),
            message: Some(reason.to_string()),
            notify_on_gui_startup: false,
            target_exe: std::env::current_exe().ok(),
        },
    );
}

/// Adds one update to the history. The history never decides anything, so a
/// failure is logged and the update goes on; a file that cannot be read is
/// left as it is.
fn record_update_history(
    dir: &Path,
    history: Result<Vec<UpdateApplyResult>, String>,
    result: &UpdateApplyResult,
) {
    let written = history.and_then(|mut history| {
        if !merge_update_history(&mut history, result) {
            return Ok(());
        }
        let excess = history.len().saturating_sub(UPDATE_HISTORY_LIMIT);
        history.drain(..excess);
        write_json_atomically(dir, UPDATE_HISTORY_FILE, &history, "update history")
    });
    if let Err(error) = written {
        log_update_event(
            "fail",
            &[("stage", "record_update_history"), ("reason", &error)],
        );
    }
}

/// Whether `result` changed the history. The same settle can be written twice,
/// and a download that keeps failing for one reason stays one row.
fn merge_update_history(history: &mut Vec<UpdateApplyResult>, result: &UpdateApplyResult) -> bool {
    if history.iter().any(|entry| {
        entry.recorded_at == result.recorded_at && entry.to_version == result.to_version
    }) {
        return false;
    }
    if let Some(last) = history.last_mut().filter(|last| {
        result.outcome == UpdateApplyOutcome::Failure
            && last.outcome == result.outcome
            && last.to_version == result.to_version
            && last.message == result.message
            && last.target_exe == result.target_exe
    }) {
        last.attempt = last.attempt.saturating_add(1);
        last.recorded_at = result.recorded_at.clone();
        return true;
    }
    history.push(result.clone());
    true
}

/// Load the last apply result, or `None` when absent or malformed.
pub fn load_update_apply_result() -> Option<UpdateApplyResult> {
    load_update_apply_result_in(&crate::paths::gwt_updates_dir())
}

/// The last apply result unless another install recorded it. Decisions about
/// this install (retry, notices) read this one.
pub fn load_own_update_apply_result() -> Option<UpdateApplyResult> {
    load_update_apply_result()
        .filter(|result| !belongs_to_another_install(result.target_exe.as_deref()))
}

/// Test-friendly variant of [`load_update_apply_result`].
pub fn load_update_apply_result_in(dir: &Path) -> Option<UpdateApplyResult> {
    let bytes = fs::read(dir.join("apply-result.json")).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Issue #3906 AC-6: whether applying an update needs elevated permissions —
/// the install location of the running executable is not writable by this
/// user (an administrator install). Decided by a write probe on the install
/// root, never by parsing OS ACLs; an unknown executable path counts as
/// writable so a dev build is never held back.
pub fn install_requires_elevation() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| install_root_for(&exe))
        .is_some_and(|root| !dir_writable(&root))
}

/// Whether unattended apply must fall back to the manual update action.
pub fn prepared_payload_requires_elevation(payload: &PreparedPayload, target_exe: &Path) -> bool {
    prepared_payload_automatic_apply_refusal(payload, target_exe).is_some()
}

/// The concrete reason a staged payload cannot be applied unattended.
/// Unknown MSI metadata or installation scope fails closed, just like a target
/// that requires administrator permissions. Manual apply remains available.
pub fn prepared_payload_automatic_apply_refusal(
    payload: &PreparedPayload,
    target_exe: &Path,
) -> Option<String> {
    let requires_elevation = match payload {
        PreparedPayload::Installer {
            kind: InstallerKind::WindowsMsi,
            path,
        } => {
            #[cfg(target_os = "windows")]
            return windows_msi::automatic_apply_refusal(path, target_exe).err();
            #[cfg(not(target_os = "windows"))]
            {
                let _ = path;
                return Some(
                    "Windows MSI installation scope cannot be verified on this platform".into(),
                );
            }
        }
        PreparedPayload::Installer {
            kind: InstallerKind::MacPkg,
            ..
        } => true,
        PreparedPayload::Installer {
            kind: InstallerKind::MacDmg,
            ..
        } => app_bundle_from_executable(target_exe)
            .is_none_or(|bundle| macos_bundle_requires_elevation(&bundle)),
        PreparedPayload::PortableBinary { .. } => {
            install_root_for(target_exe).is_none_or(|root| !dir_writable(&root))
        }
    };
    requires_elevation.then(|| "Administrator privileges required".into())
}

fn macos_bundle_requires_elevation(bundle: &Path) -> bool {
    bundle.parent().is_none_or(|parent| !dir_writable(parent))
        || (bundle.exists() && !dir_writable(bundle))
}

/// The directory an update replaces: the executable's directory, or on macOS
/// the parent of the `.app` bundle (the dmg install swaps the whole bundle).
pub fn install_root_for(exe: &Path) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        if let Some(bundle) = exe
            .ancestors()
            .find(|path| path.extension().is_some_and(|ext| ext == "app"))
        {
            return bundle.parent().map(Path::to_path_buf);
        }
    }
    exe.parent().map(Path::to_path_buf)
}

/// Whether this user can create a file in `dir` (probe file, removed again).
pub fn dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".gwt-write-probe-{}", std::process::id()));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn write_json_atomically<T: Serialize>(
    dir: &Path,
    file_name: &str,
    value: &T,
    what: &str,
) -> Result<(), String> {
    let path = dir.join(file_name);
    let tmp = dir.join(format!("{file_name}.tmp"));
    gwt_config::home::assert_test_path(&path);
    gwt_config::home::assert_test_path(&tmp);
    fs::create_dir_all(dir).map_err(|e| format!("Failed to create {what} dir: {e}"))?;
    let json = serde_json::to_string_pretty(value)
        .map_err(|e| format!("Failed to serialize {what}: {e}"))?;
    fs::write(&tmp, json).map_err(|e| format!("Failed to write {what}: {e}"))?;
    fs::rename(&tmp, &path).map_err(|e| format!("Failed to commit {what}: {e}"))?;
    Ok(())
}

/// Issue #4038 (AC-4 / AC-5): how a resume marker settled at bootstrap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateResumeOutcome {
    /// The running binary is `to_version`; the marker was removed.
    Applied,
    /// The running binary is not `to_version` (#3807 no-op apply).
    /// The failed attempt is consumed; apply-result retains its diagnostic.
    VersionMismatch { observed_version: String },
    /// Another install started the apply and did not return within the grace
    /// period. The marker is removed and no result is recorded: the running
    /// version says nothing about that apply (Issue #8211).
    Abandoned,
}

/// Issue #4038 (AC-4 / AC-5): the marker as it was found plus the outcome of
/// settling it. `marker.projects` tells the caller which Issues holds
/// to release and which sessions to resume regardless of age.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateResumeSettlement {
    pub marker: UpdateResumeMarker,
    pub outcome: UpdateResumeOutcome,
    pub result: UpdateApplyResult,
}

impl UpdateResumeSettlement {
    /// Human-readable notification-center line for this settle.
    pub fn notice(&self) -> String {
        match &self.outcome {
            UpdateResumeOutcome::Applied => {
                format!("Updated to v{}; execution resumed", self.marker.to_version)
            }
            UpdateResumeOutcome::VersionMismatch { .. } => self.result.notice(),
            UpdateResumeOutcome::Abandoned => format!(
                "Update to v{} started by another gwt install did not finish",
                self.marker.to_version
            ),
        }
    }
}

/// Issue #4038 (AC-4 / AC-5): settle the resume marker against the running
/// version. Returns `None` when no marker exists, which is what makes the
/// second bootstrap after a successful apply a no-op.
pub fn settle_update_resume_marker(
    current_version: &str,
    now: UtcTimestamp,
) -> Option<UpdateResumeSettlement> {
    settle_update_resume_at_startup(current_version, now, false)
}

/// The restarted update command can settle only a CLI attempt. The GUI owns
/// the drain holds and session restore information in its own markers.
pub fn settle_cli_update_resume_marker(
    current_version: &str,
    now: UtcTimestamp,
) -> Option<UpdateResumeSettlement> {
    settle_update_resume_at_startup(current_version, now, true)
}

fn settle_update_resume_at_startup(
    current_version: &str,
    now: UtcTimestamp,
    cli_startup: bool,
) -> Option<UpdateResumeSettlement> {
    let resume_dir = update_resume_dir();
    load_update_resume_marker_in(&resume_dir)?;
    let settlement = {
        let _lock = wait_for_pending_update_manifest_lock(&pending_update_dir()).ok()?;
        settle_update_resume_marker_for_startup(
            &resume_dir,
            &crate::paths::gwt_updates_dir(),
            current_version,
            now,
            cli_startup,
        )?
    };
    if matches!(
        settlement.outcome,
        UpdateResumeOutcome::VersionMismatch { .. }
    ) {
        if let Err(err) = discard_failed_pending_update(&settlement.marker.to_version) {
            log_update_event(
                "fail",
                &[("stage", "discard_failed_pending"), ("reason", &err)],
            );
        }
    }
    Some(settlement)
}

/// Consume a result notification when the CLI already settled its marker.
pub fn take_cli_update_resume_notice() -> Option<UpdateApplyResult> {
    let result = load_own_update_apply_result()?;
    if !result.notify_on_gui_startup {
        return None;
    }
    let _lock = wait_for_pending_update_manifest_lock(&pending_update_dir()).ok()?;
    let mut result = load_own_update_apply_result()?;
    if !result.notify_on_gui_startup {
        return None;
    }
    result.notify_on_gui_startup = false;
    persist_update_apply_result(&result).ok()?;
    Some(result)
}

/// Test-friendly variant of [`settle_update_resume_marker`].
pub fn settle_update_resume_marker_in(
    resume_dir: &Path,
    updates_dir: &Path,
    current_version: &str,
    now: UtcTimestamp,
) -> Option<UpdateResumeSettlement> {
    settle_update_resume_marker_for_startup(resume_dir, updates_dir, current_version, now, false)
}

fn settle_update_resume_marker_for_startup(
    resume_dir: &Path,
    updates_dir: &Path,
    current_version: &str,
    now: UtcTimestamp,
    cli_startup: bool,
) -> Option<UpdateResumeSettlement> {
    let marker = load_update_resume_marker_in(resume_dir)?;
    if cli_startup && !is_cli_update_restart(&marker.restart_args) {
        return None;
    }
    if marker.helper_is_running() {
        return None;
    }
    let foreign = marker.started_by_another_install();
    if foreign && (cli_startup || !marker.abandoned_by_another_install(now)) {
        log_update_event(
            "resume_left_to_owner",
            &[("to_version", &marker.to_version)],
        );
        return None;
    }
    let normalize = |v: &str| v.trim().trim_start_matches('v').to_string();
    let observed_version = normalize(current_version);
    let applied = !foreign && observed_version == normalize(&marker.to_version);
    if !applied && !foreign && marker.awaits_os_restart(os_started_at()) {
        // Neither a success nor a failure yet: the marker, the payload and the
        // hold on another apply stay for the start after that restart.
        return None;
    }
    let (outcome, result) = if applied {
        (
            UpdateResumeOutcome::Applied,
            UpdateApplyResult {
                outcome: UpdateApplyOutcome::Success,
                from_version: marker.from_version.clone(),
                to_version: normalize(&marker.to_version),
                observed_version: observed_version.clone(),
                attempt: marker.attempt,
                recorded_at: now.to_rfc3339(),
                message: None,
                notify_on_gui_startup: cli_startup,
                target_exe: marker.target_exe.clone(),
            },
        )
    } else {
        (
            if foreign {
                UpdateResumeOutcome::Abandoned
            } else {
                UpdateResumeOutcome::VersionMismatch {
                    observed_version: observed_version.clone(),
                }
            },
            UpdateApplyResult {
                outcome: UpdateApplyOutcome::Failure,
                from_version: marker.from_version.clone(),
                to_version: normalize(&marker.to_version),
                observed_version: observed_version.clone(),
                attempt: marker.attempt,
                recorded_at: now.to_rfc3339(),
                message: Some(format!(
                    "expected v{} after restart but the running binary is v{observed_version}",
                    normalize(&marker.to_version)
                )),
                notify_on_gui_startup: cli_startup,
                target_exe: marker.target_exe.clone(),
            },
        )
    };
    if !foreign {
        if let Err(err) = persist_update_apply_result_in(updates_dir, &result) {
            log_update_event(
                "fail",
                &[("stage", "record_apply_result"), ("reason", &err)],
            );
            return None;
        }
    }
    let marker_write = clear_update_resume_marker_in(resume_dir);
    if let Err(err) = marker_write {
        log_update_event(
            "fail",
            &[("stage", "settle_resume_marker"), ("reason", &err)],
        );
    }
    log_update_event(
        if applied {
            "resume_applied"
        } else if foreign {
            "resume_abandoned"
        } else {
            "resume_version_mismatch"
        },
        &[
            ("to_version", &result.to_version),
            ("observed_version", &result.observed_version),
        ],
    );
    Some(UpdateResumeSettlement {
        marker,
        outcome,
        result,
    })
}

/// SPEC-2041 Phase 19 (FR-065): per-day log file for the post-click update
/// flow. Stages and failure reasons append as JSONL entries so the failure
/// modal's `[Open log]` button has a stable target. Format:
/// `~/.gwt/logs/update-YYYY-MM-DD.log`.
pub fn update_log_path() -> PathBuf {
    update_log_path_for(time::OffsetDateTime::now_utc())
}

/// Test-friendly variant: derive the log filename from a fixed timestamp.
pub fn update_log_path_for(now: time::OffsetDateTime) -> PathBuf {
    let date = now.date();
    crate::paths::gwt_logs_dir().join(format!("update-{date}.log"))
}

/// How many days of the update log the Logs window shows.
const UPDATE_LOG_DAYS: usize = 7;
/// Above every id of a log file's own records, and still an exact number in
/// the browser.
const UPDATE_RECORD_IDS: u64 = 1 << 52;

/// The latest `limit` records of the update log, oldest first, as gwt's own
/// log shows them (logs-window FR-010).
pub fn update_log_records(limit: usize) -> Vec<crate::logging::LogEvent> {
    let Ok(files) = fs::read_dir(crate::paths::gwt_logs_dir()) else {
        return Vec::new();
    };
    let mut days: Vec<PathBuf> = files
        .filter_map(|file| Some(file.ok()?.path()))
        .filter(|path| {
            path.file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| name.starts_with("update-") && name.ends_with(".log"))
        })
        .collect();
    days.sort();
    let mut records = Vec::new();
    for path in days.iter().rev().take(UPDATE_LOG_DAYS).rev() {
        let text = fs::read(path).unwrap_or_default();
        records.extend(
            String::from_utf8_lossy(&text)
                .lines()
                .filter_map(update_log_record),
        );
    }
    records.drain(..records.len().saturating_sub(limit));
    for (id, record) in (UPDATE_RECORD_IDS..).zip(&mut records) {
        record.id = id;
    }
    records
}

fn update_log_record(line: &str) -> Option<crate::logging::LogEvent> {
    use crate::logging::{LogEvent, LogLevel};
    let mut fields: serde_json::Map<String, serde_json::Value> = serde_json::from_str(line).ok()?;
    let mut take = |key: &str| match fields.remove(key) {
        Some(serde_json::Value::String(text)) => Some(text),
        _ => None,
    };
    let at = UtcTimestamp::parse_rfc3339(&take("ts")?)?;
    let stage = take("stage")?;
    let severity = if stage == "warn" {
        LogLevel::Warn
    } else if stage.contains("fail") {
        LogLevel::Error
    } else {
        LogLevel::Info
    };
    let what = match take("reason") {
        Some(reason) => format!("Update {}: {reason}", stage.replace('_', " ")),
        None => format!("Update {}", stage.replace('_', " ")),
    };
    let mut record = LogEvent::new(severity, "gwt.update", what);
    record.timestamp = at;
    record.fields = fields;
    Some(record)
}

/// Latest project-local observation of a staged update. This is diagnostic
/// information, never authority to apply an update or a liveness guarantee.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateWaitObservation {
    pub version: String,
    pub stage: String,
    pub reason: String,
    pub observed_at: String,
    pub next_evaluation_at: Option<String>,
}

pub fn load_update_wait_observation(project_root: &Path) -> Option<UpdateWaitObservation> {
    let path = crate::paths::gwt_project_dir_for_repo_path(project_root).join("update-wait.json");
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// Refresh the snapshot on every evaluation, but keep unchanged reasons out
/// of the daily log. Different projects never overwrite each other's state.
fn record_wait_observation(entry: &serde_json::Map<String, serde_json::Value>) -> bool {
    let string = |key: &str| entry.get(key).and_then(serde_json::Value::as_str);
    let (Some(project), Some(version), Some(stage), Some(reason)) = (
        string("project_root"),
        string("version"),
        string("stage"),
        string("reason"),
    ) else {
        return false;
    };
    if !stage.starts_with("pending_") {
        return false;
    }
    let project = Path::new(project);
    let observation = UpdateWaitObservation {
        version: version.to_owned(),
        stage: stage.to_owned(),
        reason: reason.to_owned(),
        observed_at: string("observed_at")
            .or_else(|| string("ts"))
            .unwrap_or_default()
            .to_owned(),
        next_evaluation_at: string("next_evaluation_at").map(str::to_owned),
    };
    let unchanged = load_update_wait_observation(project).is_some_and(|prior| {
        prior.version == observation.version
            && prior.stage == observation.stage
            && prior.reason == observation.reason
    });
    let dir = crate::paths::gwt_project_dir_for_repo_path(project);
    let written = serde_json::to_vec(&observation).ok().is_some_and(|bytes| {
        fs::create_dir_all(&dir)
            .and_then(|()| crate::atomic_file::write_atomic(&dir.join("update-wait.json"), &bytes))
            .is_ok()
    });
    // A failed diagnostic write must not suppress the only remaining log.
    unchanged && written
}

/// SPEC-2041 Phase 19 (FR-065): append a structured stage entry to the
/// per-day update log. Failures are silently dropped because logging must
/// never block the apply path. Each line is a JSON object so downstream
/// tooling (and the frontend `[Open log]` action) can parse it.
pub fn log_update_event(stage: &str, fields: &[(&str, &str)]) {
    let path = update_log_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut entry = serde_json::Map::new();
    entry.insert(
        "ts".to_string(),
        serde_json::Value::String(UtcTimestamp::now().to_rfc3339()),
    );
    entry.insert(
        "stage".to_string(),
        serde_json::Value::String(stage.to_string()),
    );
    for (k, v) in fields {
        entry.insert(
            (*k).to_string(),
            serde_json::Value::String((*v).to_string()),
        );
    }
    if record_wait_observation(&entry) {
        return;
    }
    let line = match serde_json::to_string(&entry) {
        Ok(s) => format!("{s}\n"),
        Err(_) => return,
    };
    use std::io::Write;
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all(line.as_bytes());
    }
}

/// Compare two semver-ish versions, returning `true` when `candidate` is
/// strictly newer than `current`. Refuses to act on unparseable input on
/// either side so a malformed manifest cannot silently authorize an apply
/// (CodeRabbit review on PR #2630).
/// Issue #3807 (AC-1): `CFBundleShortVersionString` of the `.app` bundle that
/// contains `exe`. A running process keeps its compiled version after the
/// bundle on disk has been replaced, so update decisions read the bundle.
pub fn installed_bundle_version(exe: &Path) -> Option<Version> {
    let plist = app_bundle_from_executable(exe)?
        .join("Contents")
        .join("Info.plist");
    let plist = fs::read_to_string(plist).ok()?;
    let value = plist
        .split("<key>CFBundleShortVersionString</key>")
        .nth(1)?
        .trim_start()
        .strip_prefix("<string>")?
        .split("</string>")
        .next()?;
    parse_tag_version(value)
}

/// Issue #3807 (AC-1): the newer of the compiled version and the version of
/// the installed bundle that contains `exe`.
pub fn effective_current_version_for(compiled: &str, exe: Option<&Path>) -> String {
    let installed = exe.and_then(installed_bundle_version);
    match (parse_tag_version(compiled), installed) {
        (Some(compiled), Some(installed)) if installed > compiled => installed.to_string(),
        (Some(compiled), _) => compiled.to_string(),
        (None, Some(installed)) => installed.to_string(),
        (None, None) => compiled.trim().trim_start_matches('v').to_string(),
    }
}

/// [`effective_current_version_for`] for this process.
pub fn effective_current_version() -> String {
    effective_current_version_for(
        env!("CARGO_PKG_VERSION"),
        std::env::current_exe().ok().as_deref(),
    )
}

pub fn pending_version_is_newer(candidate: &str, current: &str) -> bool {
    let trim = |v: &str| v.trim().trim_start_matches('v').to_string();
    let candidate_trim = trim(candidate);
    let current_trim = trim(current);
    match (
        Version::parse(&candidate_trim),
        Version::parse(&current_trim),
    ) {
        (Ok(c), Ok(curr)) => c > curr,
        // Refuse to act on unparseable input so a malformed manifest cannot
        // silently trigger an apply.
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledDockerLinuxBundle {
    pub version: String,
    pub gwt_path: PathBuf,
    pub gwtd_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ApplyPlan {
    Portable { url: String },
    Installer { url: String, kind: InstallerKind },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Platform {
    os: String,
    arch: String,
}

impl Platform {
    fn detect() -> Self {
        Self {
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
        }
    }

    fn artifact(&self) -> Option<&'static str> {
        match (self.os.as_str(), self.arch.as_str()) {
            ("linux", "x86_64") => Some("linux-x86_64"),
            ("linux", "aarch64") => Some("linux-aarch64"),
            ("macos", "x86_64") => Some("macos-x86_64"),
            ("macos", "aarch64") => Some("macos-arm64"),
            ("windows", "x86_64") => Some("windows-x86_64"),
            _ => None,
        }
    }

    fn binary_name(&self) -> String {
        crate::release_contract::bundle_binary_names(&self.os)
            .and_then(|names| names.into_iter().next())
            .unwrap_or_else(|| {
                if self.os == "windows" {
                    "gwt.exe".to_string()
                } else {
                    "gwt".to_string()
                }
            })
    }

    fn portable_asset_name(&self) -> Option<String> {
        crate::release_contract::portable_asset_name(&self.os, &self.arch)
    }
}

fn normalize_docker_linux_arch(raw: &str) -> Option<&'static str> {
    match raw
        .trim()
        .to_ascii_lowercase()
        .split('/')
        .next()
        .unwrap_or_default()
    {
        "x86_64" | "amd64" | "x64" => Some("x86_64"),
        "aarch64" | "arm64" => Some("aarch64"),
        _ => None,
    }
}

fn docker_linux_bundle_asset_name(arch: &str) -> Result<String, String> {
    match normalize_docker_linux_arch(arch) {
        Some("x86_64") => Ok("gwt-linux-x86_64.tar.gz".to_string()),
        Some("aarch64") => Ok("gwt-linux-aarch64.tar.gz".to_string()),
        Some(other) => Ok(format!("gwt-linux-{other}.tar.gz")),
        None => Err(format!(
            "Unsupported Docker Linux bundle architecture: {arch}. Expected x86_64/amd64 or aarch64/arm64"
        )),
    }
}

#[derive(Debug, Clone)]
pub struct UpdateManager {
    current_version: Version,
    channel: UpdateChannel,
    owner: String,
    repo: String,
    ttl: Duration,
    api_base_url: String,
    cache_path: PathBuf,
    updates_dir: PathBuf,
    client: reqwest::Client,
    release_client: Client,
}

#[derive(Clone)]
struct ReleaseFetchError {
    message: String,
    retry_at: Option<UtcTimestamp>,
}

type ReleaseFlight = Arc<OnceLock<Result<GitHubRelease, ReleaseFetchError>>>;
static LATEST_RELEASE_FLIGHTS: OnceLock<Mutex<HashMap<String, ReleaseFlight>>> = OnceLock::new();

impl From<String> for ReleaseFetchError {
    fn from(message: String) -> Self {
        Self {
            message,
            retry_at: None,
        }
    }
}

// Resolve lazily, only for the canonical API. Never store secrets in a Debug type
// or client default headers (the download client follows asset redirects).
fn release_token_with(
    mut env: impl FnMut(&str) -> Option<String>,
    gh: impl FnOnce() -> Option<String>,
) -> Option<HeaderValue> {
    let token = ["GH_TOKEN", "GITHUB_TOKEN"]
        .into_iter()
        .find_map(|key| env(key).filter(|value| !value.trim().is_empty()))
        .or_else(gh)
        .filter(|value| !value.trim().is_empty())?;
    let mut header = HeaderValue::from_str(&format!("Bearer {}", token.trim())).ok()?;
    header.set_sensitive(true);
    Some(header)
}

fn release_token() -> Option<HeaderValue> {
    release_token_with(
        |key| std::env::var(key).ok(),
        || {
            use crate::process_console::{
                global, spawn_logged_blocking_with_deadline, ProcessKind, SpawnOptions,
            };
            let output = spawn_logged_blocking_with_deadline(
                &global(),
                ProcessKind::Gh,
                "gh",
                &["auth", "token", "--hostname", "github.com"],
                SpawnOptions::new("gh auth token --hostname github.com").forward_output(false),
                std::time::Instant::now() + CONNECT_TIMEOUT,
            )
            .ok()?;
            output.success().then_some(output.stdout)
        },
    )
}

fn release_http_failure(
    status: reqwest::StatusCode,
    headers: &HeaderMap,
    body: &str,
    now: UtcTimestamp,
) -> (&'static str, Option<UtcTimestamp>) {
    if status != reqwest::StatusCode::FORBIDDEN && status != reqwest::StatusCode::TOO_MANY_REQUESTS
    {
        return ("http_error", None);
    }
    let header = |name| headers.get(name).and_then(|value| value.to_str().ok());
    let primary = header("x-ratelimit-remaining") == Some("0");
    let limited = primary
        || status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || header("retry-after").is_some()
        || crate::github_quota::is_rate_limit_stderr(body);
    if !limited {
        return ("forbidden", None);
    }
    let reset = primary
        .then(|| {
            header("x-ratelimit-reset")?
                .parse::<i64>()
                .ok()
                .and_then(UtcTimestamp::from_unix_seconds)
        })
        .flatten();
    let retry_after = header("retry-after").and_then(|value| {
        value
            .parse::<i64>()
            .ok()
            .filter(|seconds| *seconds >= 0)
            .map(time::Duration::seconds)
            .and_then(|delay| now.checked_add(delay))
            .or_else(|| http_date::parse_http_retry_date(value))
    });
    // Honour both lower bounds if GitHub supplies both headers.
    let deadline = reset
        .into_iter()
        .chain(retry_after)
        .max()
        .filter(|deadline| *deadline > now)
        .unwrap_or(now + time::Duration::seconds(60));
    (
        if primary {
            "primary_rate_limit"
        } else {
            "secondary_rate_limit"
        },
        Some(deadline),
    )
}

impl Default for UpdateManager {
    fn default() -> Self {
        Self::new()
    }
}

impl UpdateManager {
    /// Create a new update manager for the current running version.
    pub fn new() -> Self {
        let current_version = running_version();

        let cache_path = crate::paths::gwt_update_cache_path();
        let updates_dir = crate::paths::gwt_updates_dir();

        let mut headers = HeaderMap::new();
        headers.insert(
            USER_AGENT,
            HeaderValue::from_str(&format!("gwt/{}", env!("CARGO_PKG_VERSION")))
                .unwrap_or_else(|_| HeaderValue::from_static("gwt")),
        );
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/vnd.github+json"),
        );

        let release_client = Client::builder()
            .default_headers(headers.clone())
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .expect("valid release HTTP client configuration");
        let client = reqwest::Client::builder()
            .default_headers(headers)
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(DOWNLOAD_STALL_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        // SPEC-2041 Phase 19 (T-137 enabler): allow Gate 2 mock smokes to
        // redirect the update API to a local fixture by setting
        // `GWT_UPDATE_API_BASE_URL`. Empty values fall back to the default so
        // an accidental `export GWT_UPDATE_API_BASE_URL=` does not break
        // production updates.
        let api_base_url = crate::env::var("GWT_UPDATE_API_BASE_URL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_API_BASE_URL.to_string());

        let channel =
            UpdateChannel::resolve(configured_update_channel().as_deref(), &current_version);

        Self {
            current_version,
            channel,
            owner: DEFAULT_OWNER.to_string(),
            repo: DEFAULT_REPO.to_string(),
            ttl: DEFAULT_TTL,
            api_base_url,
            cache_path,
            updates_dir,
            client,
            release_client,
        }
    }

    #[cfg(test)]
    fn with_api_base_url(mut self, api_base_url: impl Into<String>) -> Self {
        self.api_base_url = api_base_url.into();
        self
    }

    #[cfg(test)]
    fn with_channel(mut self, channel: UpdateChannel) -> Self {
        self.channel = channel;
        self
    }

    #[cfg(test)]
    fn with_cache_path(mut self, path: PathBuf) -> Self {
        self.cache_path = path;
        self
    }

    #[cfg(test)]
    fn with_current_exe(mut self, exe: &Path) -> Self {
        self.current_version = parse_tag_version(&effective_current_version_for(
            env!("CARGO_PKG_VERSION"),
            Some(exe),
        ))
        .unwrap_or_else(|| Version::new(0, 0, 0));
        self
    }

    #[cfg(test)]
    fn with_updates_dir(mut self, dir: PathBuf) -> Self {
        self.updates_dir = dir;
        self
    }

    pub fn check(&self, force: bool) -> UpdateState {
        self.check_for_executable(force, None)
    }

    pub fn check_for_executable(&self, force: bool, current_exe: Option<&Path>) -> UpdateState {
        self.check_for_executable_impl(force, current_exe, false)
    }

    /// Explicit user discovery bypasses cached outcomes and automatic retry
    /// policy. It only discovers a candidate; staging still requires the
    /// existing user-confirmed apply route.
    pub fn check_manual_for_executable(&self, current_exe: Option<&Path>) -> UpdateState {
        log_update_event("check_started", &[("source", "manual")]);
        self.check_for_executable_impl(true, current_exe, true)
    }

    fn check_for_executable_impl(
        &self,
        force: bool,
        current_exe: Option<&Path>,
        allow_failed_release: bool,
    ) -> UpdateState {
        let now = UtcTimestamp::now();
        let cache = read_cache(&self.cache_path).ok();

        if !force {
            if let Some(cache) = &cache {
                if Duration::try_from(now.signed_duration_since(cache.checked_at))
                    .is_ok_and(|age| age < self.ttl)
                    && !self.cached_for_another_channel(cache)
                {
                    return self.state_from_cache(cache, current_exe);
                }
            }
        }

        match self.fetch_latest_release() {
            Ok(release) => {
                let Some(latest_ver) = parse_tag_version(&release.tag_name) else {
                    return UpdateState::Failed {
                        message: format!(
                            "Failed to parse release tag as version: {}",
                            release.tag_name
                        ),
                        failed_at: now,
                        retry_at: None,
                    };
                };

                let platform = Platform::detect();

                let portable_asset_url = platform
                    .portable_asset_name()
                    .and_then(|name| release.assets.iter().find(|a| a.name == name))
                    .map(|a| a.browser_download_url.clone());

                let installer_asset_url = find_installer_asset_url(&platform, &release.assets);

                let asset_url = choose_apply_plan(
                    &platform,
                    current_exe,
                    portable_asset_url.as_deref(),
                    installer_asset_url.as_deref(),
                )
                .map(|p| match p {
                    ApplyPlan::Portable { url } => url,
                    ApplyPlan::Installer { url, .. } => url,
                });

                let cache_file = UpdateCacheFile {
                    checked_at: now,
                    latest_version: Some(latest_ver.to_string()),
                    release_url: Some(release.html_url.clone()),
                    portable_asset_url,
                    installer_asset_url,
                    asset_url: asset_url.clone(),
                };
                let _ = write_cache(&self.cache_path, &cache_file);

                if latest_ver > self.current_version
                    && (allow_failed_release || self.is_normal_update_candidate(&latest_ver))
                {
                    UpdateState::Available {
                        current: self.current_version.to_string(),
                        latest: latest_ver.to_string(),
                        release_url: release.html_url,
                        asset_url,
                        checked_at: now,
                    }
                } else {
                    UpdateState::UpToDate {
                        checked_at: Some(now),
                    }
                }
            }
            Err(err) => {
                if !force {
                    if let Some(cache) = &cache {
                        return self.state_from_cache(cache, current_exe);
                    }
                }
                UpdateState::Failed {
                    message: err.message,
                    failed_at: now,
                    retry_at: err.retry_at,
                }
            }
        }
    }

    pub fn prepare_update(&self, latest: &str, asset_url: &str) -> Result<PreparedPayload, String> {
        // SPEC-2041 Phase 19 backward-compat shim: callers that don't need
        // download progress (CLI `gwt update`, legacy GUI flow) reuse the
        // chunked downloader via a no-op callback.
        self.prepare_update_with_progress(latest, asset_url, &mut |_, _| {})
    }

    /// SPEC-2041 Phase 19 (FR-054): like [`Self::prepare_update`] but invokes
    /// `progress` for every download chunk. The callback receives `(downloaded
    /// bytes so far, advertised total if any)`. The final invocation sees
    /// `downloaded == total` whenever the server provided `Content-Length`.
    pub fn prepare_update_with_progress(
        &self,
        latest: &str,
        asset_url: &str,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<PreparedPayload, String> {
        self.prepare_update_cancellable(latest, asset_url, progress, None)
    }

    pub fn prepare_update_cancellable(
        &self,
        latest: &str,
        asset_url: &str,
        progress: &mut dyn FnMut(u64, Option<u64>),
        cancelled: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<PreparedPayload, String> {
        let release = self.fetch_release_by_tag(latest)?;
        let asset = release
            .assets
            .iter()
            .find(|asset| asset.browser_download_url == asset_url)
            .ok_or_else(|| format!("Release {latest} does not list the selected update asset"))?;
        let update_dir = self
            .updates_dir
            .join(format!("v{}", latest.trim().trim_start_matches('v')));
        fs::create_dir_all(&update_dir).map_err(|e| format!("Failed to create update dir: {e}"))?;

        let asset_name = asset_name_from_url(asset_url).unwrap_or_else(|| "gwt-update".to_string());
        let dest = update_dir.join(&asset_name);

        self.download_asset_with_progress(asset, &dest, progress, cancelled)?;

        let dest_str = dest.to_string_lossy().to_string();
        if dest_str.ends_with(".tar.gz") || dest_str.ends_with(".zip") {
            let extract_dir = update_dir.join("extract");
            let _ = fs::remove_dir_all(&extract_dir);
            fs::create_dir_all(&extract_dir)
                .map_err(|e| format!("Failed to create extract dir: {e}"))?;
            extract_archive(&dest, &extract_dir)?;
            let platform = Platform::detect();
            let binary_name = platform.binary_name();
            let (binary_path, daemon_path) =
                find_extracted_bundle_binaries(&extract_dir, &binary_name)?;
            ensure_executable(&binary_path)?;
            ensure_executable(&daemon_path)?;
            return Ok(PreparedPayload::PortableBinary { path: binary_path });
        }

        if dest_str.ends_with(".pkg") {
            return Ok(PreparedPayload::Installer {
                path: dest,
                kind: InstallerKind::MacPkg,
            });
        }

        if dest_str.ends_with(".dmg") {
            return Ok(PreparedPayload::Installer {
                path: dest,
                kind: InstallerKind::MacDmg,
            });
        }

        if dest_str.ends_with(".msi") {
            return Ok(PreparedPayload::Installer {
                path: dest,
                kind: InstallerKind::WindowsMsi,
            });
        }

        // Portable direct binary.
        ensure_executable(&dest)?;
        Ok(PreparedPayload::PortableBinary { path: dest })
    }

    pub fn install_latest_docker_linux_bundle(
        &self,
        target_arch: &str,
        target_gwt: &Path,
        target_gwtd: &Path,
    ) -> Result<InstalledDockerLinuxBundle, String> {
        let release = self.fetch_latest_release().map_err(|error| error.message)?;
        let version = parse_tag_version(&release.tag_name)
            .ok_or_else(|| {
                format!(
                    "Failed to parse release tag as version: {}",
                    release.tag_name
                )
            })?
            .to_string();
        let asset_name = docker_linux_bundle_asset_name(target_arch)?;
        let asset = release
            .assets
            .iter()
            .find(|asset| asset.name == asset_name)
            .ok_or_else(|| {
                format!(
                    "Latest release {} does not include required Docker bundle asset {}",
                    release.html_url, asset_name
                )
            })?;

        self.install_docker_linux_bundle(&version, asset, target_gwt, target_gwtd)
    }

    fn install_docker_linux_bundle(
        &self,
        version: &str,
        asset: &GitHubAsset,
        target_gwt: &Path,
        target_gwtd: &Path,
    ) -> Result<InstalledDockerLinuxBundle, String> {
        let update_dir = self
            .updates_dir
            .join("docker")
            .join(format!("v{}", version.trim().trim_start_matches('v')));
        fs::create_dir_all(&update_dir).map_err(|e| format!("Failed to create update dir: {e}"))?;

        let dest = update_dir.join(&asset.name);
        self.download_asset_with_progress(asset, &dest, &mut |_, _| {}, None)?;

        let extract_dir = update_dir.join("extract");
        let _ = fs::remove_dir_all(&extract_dir);
        fs::create_dir_all(&extract_dir)
            .map_err(|e| format!("Failed to create extract dir: {e}"))?;
        extract_archive(&dest, &extract_dir)?;
        let (gwt_source, gwtd_source) =
            find_extracted_bundle_binaries(&extract_dir, DOCKER_LINUX_PRIMARY_BINARY_NAME)?;
        ensure_executable(&gwt_source)?;
        ensure_executable(&gwtd_source)?;
        replace_executables_with_retry(&[
            (target_gwtd, gwtd_source.as_path()),
            (target_gwt, gwt_source.as_path()),
        ])?;

        Ok(InstalledDockerLinuxBundle {
            version: version.to_string(),
            gwt_path: target_gwt.to_path_buf(),
            gwtd_path: target_gwtd.to_path_buf(),
        })
    }

    /// SPEC-2041 Phase 19 (FR-054): chunked downloader that drives a progress
    /// callback. Reads the response in 64 KiB chunks so the callback fires
    /// frequently enough to render a smooth progress bar without overwhelming
    /// the WebSocket. The callback receives `(downloaded bytes so far,
    /// `Content-Length` if the server advertised one)`. The first invocation
    /// always fires with `(0, total)` so frontends can size the progress bar
    /// before any bytes arrive.
    fn download_asset_with_progress(
        &self,
        asset: &GitHubAsset,
        dest: &Path,
        progress: &mut dyn FnMut(u64, Option<u64>),
        cancelled: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<(), String> {
        use std::io::Write;
        let expected = asset
            .digest
            .as_deref()
            .and_then(|digest| digest.strip_prefix("sha256:"))
            .filter(|digest| digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| {
                let error = format!("Missing or invalid SHA-256 digest for {}", asset.name);
                log_update_event("payload_integrity_failed", &[("reason", &error)]);
                error
            })?;

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("Failed to create download runtime: {e}"))?;
        let file = runtime.block_on(async {
            let transfer = async {
                let mut response = self
                    .client
                    .get(&asset.browser_download_url)
                    .send().await
                    .map_err(|e| format!("Download failed: {e}"))?;
                if !response.status().is_success() {
                    return Err(format!("Download failed with status {}", response.status()));
                }

                let total = response.content_length();
                progress(0, total);

                let parent = dest.parent().ok_or("Invalid payload path")?;
                let mut file = tempfile::NamedTempFile::new_in(parent)
                    .map_err(|e| format!("Failed to create temporary payload file: {e}"))?;
                let mut hasher = Sha256::new();
                let mut downloaded: u64 = 0;
                while let Some(chunk) = response
                    .chunk()
                    .await
                    .map_err(|e| format!("Failed to read payload chunk: {e}"))?
                {
                    file.write_all(&chunk)
                        .map_err(|e| format!("Failed to write payload: {e}"))?;
                    hasher.update(&chunk);
                    downloaded = downloaded.saturating_add(chunk.len() as u64);
                    progress(downloaded, total);
                }
                // Ensure the final progress tick reflects the actual on-disk size,
                // even when the server omitted Content-Length.
                progress(downloaded, total.or(Some(downloaded)));

                if downloaded == 0 {
                    return Err("Downloaded payload is empty".to_string());
                }
                let actual = format!("{:x}", hasher.finalize());
                if !expected.eq_ignore_ascii_case(&actual) {
                    let error = format!(
                        "SHA-256 checksum mismatch for {}: expected {expected}, got {actual}",
                        asset.name
                    );
                    log_update_event("payload_integrity_failed", &[("reason", &error)]);
                    return Err(error);
                }
                Ok(file)
            };
            match cancelled {
                Some(mut cancelled) => tokio::select! {
                    biased;
                    _ = cancelled.wait_for(|cancelled| *cancelled) => Err("Update download cancelled".to_string()),
                    result = transfer => result,
                },
                None => transfer.await,
            }
        })?;
        file.persist(dest)
            .map_err(|e| format!("Failed to stage verified payload: {e}"))?;
        Ok(())
    }

    pub fn write_restart_args_file(&self, path: &Path, args: Vec<String>) -> Result<(), String> {
        self.write_restart_args_file_with_elevation(path, args, true)
    }

    pub fn write_restart_args_file_with_elevation(
        &self,
        path: &Path,
        args: Vec<String>,
        allow_elevation: bool,
    ) -> Result<(), String> {
        gwt_config::home::assert_test_path(path);
        let parent = path
            .parent()
            .ok_or_else(|| "Invalid args file path".to_string())?;
        fs::create_dir_all(parent).map_err(|e| format!("Failed to create args dir: {e}"))?;
        let cwd = std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .to_string_lossy()
            .to_string();
        write_json_atomic(
            path,
            &RestartArgsFile {
                args,
                cwd,
                allow_elevation,
            },
        )
        .map_err(|e| format!("Failed to write args file: {e}"))
    }

    pub fn read_restart_args_file(path: &Path) -> Result<Vec<String>, String> {
        Ok(Self::read_restart_args_file_config(path)?.args)
    }

    fn read_restart_args_file_config(path: &Path) -> Result<RestartArgsFile, String> {
        let bytes = fs::read(path).map_err(|e| format!("Failed to read args file: {e}"))?;
        let parsed: RestartArgsFile = serde_json::from_slice(&bytes)
            .map_err(|e| format!("Failed to parse args file: {e}"))?;
        Ok(parsed)
    }

    pub fn spawn_internal_apply_update(
        &self,
        helper_exe: &Path,
        old_pid: u32,
        target_exe: &Path,
        new_exe: &Path,
        args_file: &Path,
    ) -> Result<u32, String> {
        self.spawn_internal_apply_update_with_executor(
            helper_exe,
            old_pid,
            target_exe,
            new_exe,
            args_file,
            &SystemProcessExecutor,
        )?
        .ok_or_else(|| "Update helper spawn did not return a process ID".to_string())
    }

    /// SPEC-3014 FR-002: executor-injectable variant of
    /// [`Self::spawn_internal_apply_update`] (fire-and-forget helper spawn).
    pub fn spawn_internal_apply_update_with_executor(
        &self,
        helper_exe: &Path,
        old_pid: u32,
        target_exe: &Path,
        new_exe: &Path,
        args_file: &Path,
        executor: &dyn ProcessExecutor,
    ) -> Result<Option<u32>, String> {
        let request = ProcessRequest::new(helper_exe)
            .arg("__internal")
            .arg("apply-update")
            .arg("--old-pid")
            .arg(old_pid.to_string())
            .arg("--target")
            .arg(target_exe)
            .arg("--source")
            .arg(new_exe)
            .arg("--args-file")
            .arg(args_file)
            .mode(ExecutionMode::Spawn);
        executor
            .run(request)
            .map(|output| output.spawned_pid)
            .map_err(|e| format!("Failed to spawn update helper: {e}"))
    }

    pub fn spawn_internal_run_installer(
        &self,
        helper_exe: &Path,
        old_pid: u32,
        target_exe: &Path,
        installer: &Path,
        installer_kind: InstallerKind,
        args_file: &Path,
    ) -> Result<u32, String> {
        self.spawn_internal_run_installer_with_executor(
            helper_exe,
            old_pid,
            target_exe,
            installer,
            installer_kind,
            args_file,
            &SystemProcessExecutor,
        )?
        .ok_or_else(|| "Installer helper spawn did not return a process ID".to_string())
    }

    /// SPEC-3014 FR-002: executor-injectable variant of
    /// [`Self::spawn_internal_run_installer`] (fire-and-forget helper spawn).
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_internal_run_installer_with_executor(
        &self,
        helper_exe: &Path,
        old_pid: u32,
        target_exe: &Path,
        installer: &Path,
        installer_kind: InstallerKind,
        args_file: &Path,
        executor: &dyn ProcessExecutor,
    ) -> Result<Option<u32>, String> {
        let request = ProcessRequest::new(helper_exe)
            .arg("__internal")
            .arg("run-installer")
            .arg("--old-pid")
            .arg(old_pid.to_string())
            .arg("--target")
            .arg(target_exe)
            .arg("--installer")
            .arg(installer)
            .arg("--installer-kind")
            .arg(match installer_kind {
                InstallerKind::MacDmg => "mac_dmg",
                InstallerKind::MacPkg => "mac_pkg",
                InstallerKind::WindowsMsi => "windows_msi",
            })
            .arg("--args-file")
            .arg(args_file)
            .mode(ExecutionMode::Spawn);
        executor
            .run(request)
            .map(|output| output.spawned_pid)
            .map_err(|e| format!("Failed to spawn installer helper: {e}"))
    }

    pub fn make_helper_copy(&self, current_exe: &Path, latest: &str) -> Result<PathBuf, String> {
        let update_dir = self
            .updates_dir
            .join(format!("v{}", latest.trim().trim_start_matches('v')));
        fs::create_dir_all(&update_dir).map_err(|e| format!("Failed to create update dir: {e}"))?;

        let helper_name = helper_file_name(
            std::env::consts::OS,
            current_exe.file_name().and_then(|s| s.to_str()),
        );
        let helper_path = update_dir.join(helper_name);

        // macOS stops a program whose file was written over, so a helper left by
        // an earlier try is replaced, never rewritten.
        let _ = fs::remove_file(&helper_path);
        fs::copy(current_exe, &helper_path)
            .map_err(|e| format!("Failed to copy update helper: {e}"))?;
        Ok(helper_path)
    }

    pub fn cache_path(&self) -> &Path {
        &self.cache_path
    }

    pub fn updates_dir(&self) -> &Path {
        &self.updates_dir
    }

    fn fetch_latest_release(&self) -> Result<GitHubRelease, ReleaseFetchError> {
        // The list is newest-first by creation; one page covers every RC
        // of the cycle in progress and the formal release before it.
        let endpoint = match self.channel {
            UpdateChannel::Stable => "releases/latest",
            UpdateChannel::Rc => "releases?per_page=30",
        };
        let url = format!(
            "{}/repos/{}/{}/{endpoint}",
            self.api_base_url.trim_end_matches('/'),
            self.owner,
            self.repo
        );
        // Managers are created independently by startup/periodic and manual
        // workers. Share only an active network lookup, never a completed
        // outcome: a later explicit Check must make a fresh request.
        let flights = LATEST_RELEASE_FLIGHTS.get_or_init(Mutex::default);
        let flight = flights
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(url.clone())
            .or_default()
            .clone();
        let result = flight
            .get_or_init(|| match self.channel {
                UpdateChannel::Stable => self.fetch_release(&url, "latest release"),
                UpdateChannel::Rc => self
                    .fetch_release_json::<Vec<GitHubRelease>>(&url, "release list")
                    .and_then(|releases| {
                        newest_published_release(releases).ok_or_else(|| {
                            "Failed to fetch release list: no published release"
                                .to_string()
                                .into()
                        })
                    }),
            })
            .clone();
        let mut flights = flights
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if flights
            .get(&url)
            .is_some_and(|active| Arc::ptr_eq(active, &flight))
        {
            flights.remove(&url);
        }
        result
    }

    /// SPEC #2780 v2 Amendment (FR-011): fetch a release by its tag name so the
    /// Release Notes window can request any historical version, not just
    /// `latest`. The tag is normalized to the `v` prefix that GitHub uses.
    ///
    /// `GitHubRelease` is an internal type; external callers should use
    /// [`Self::resolve_state_for_version`] which returns the public
    /// [`UpdateState`] type.
    fn fetch_release_by_tag(&self, tag: &str) -> Result<GitHubRelease, String> {
        let normalized = tag.trim().trim_start_matches('v');
        let url = format!(
            "{}/repos/{}/{}/releases/tags/v{}",
            self.api_base_url.trim_end_matches('/'),
            self.owner,
            self.repo,
            normalized
        );
        self.fetch_release(&url, &format!("release v{normalized}"))
            .map_err(|error| error.message)
    }

    /// Fetch and parse release notes for a single GitHub Release tag.
    ///
    /// This is used by older binaries whose bundled `CHANGELOG.md` cannot
    /// contain notes for a newer release discovered through update polling.
    pub fn fetch_release_notes_entry(
        &self,
        version: &str,
    ) -> Result<Option<crate::release_notes::ReleaseEntry>, String> {
        let release = self.fetch_release_by_tag(version)?;
        let normalized = parse_tag_version(&release.tag_name).ok_or_else(|| {
            format!(
                "Failed to parse release tag as version: {}",
                release.tag_name
            )
        })?;
        let requested = version.trim().trim_start_matches('v');
        let normalized = normalized.to_string();
        if normalized != requested {
            return Err(format!(
                "Release tag mismatch: requested v{requested} but server returned v{normalized}"
            ));
        }

        Ok(release
            .body
            .as_deref()
            .and_then(|body| crate::release_notes::parse_release_body(&normalized, body)))
    }

    fn release_request(
        &self,
        url: &str,
        token: impl FnOnce() -> Option<HeaderValue>,
    ) -> reqwest::blocking::RequestBuilder {
        let request = self.release_client.get(url);
        let canonical = reqwest::Url::parse(url).is_ok_and(|url| {
            url.scheme() == "https"
                && url.host_str() == Some("api.github.com")
                && url.port_or_known_default() == Some(443)
                && url.username().is_empty()
                && url.password().is_none()
        });
        if canonical {
            if let Some(token) = token() {
                return request.header(AUTHORIZATION, token);
            }
        }
        request
    }

    fn fetch_release(&self, url: &str, label: &str) -> Result<GitHubRelease, ReleaseFetchError> {
        self.fetch_release_json(url, label)
    }

    fn fetch_release_json<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        label: &str,
    ) -> Result<T, ReleaseFetchError> {
        let res = self
            .release_request(url, release_token)
            .send()
            .map_err(|error| {
                log_update_event("release_request_failed", &[("reason", &error.to_string())]);
                // Nobody who reads this has asked for an address of the API.
                if error.is_connect() || error.is_timeout() {
                    "gwt could not reach GitHub. Check the internet connection, then try again."
                        .to_string()
                } else {
                    format!("Failed to fetch {label}: {error}")
                }
            })?;
        if !res.status().is_success() {
            let status = res.status();
            let headers = res.headers().clone();
            let body = res.text().unwrap_or_default();
            let (reason, retry_at) =
                release_http_failure(status, &headers, &body, UtcTimestamp::now());
            let retry = retry_at.map(|time| time.to_rfc3339()).unwrap_or_default();
            log_update_event(
                "release_request_failed",
                &[
                    ("status", status.as_str()),
                    ("reason", reason),
                    ("retry_at", &retry),
                ],
            );
            return Err(ReleaseFetchError {
                message: format!("Failed to fetch {label}: status {status} ({reason})"),
                retry_at,
            });
        }
        res.json::<T>()
            .map_err(|e| format!("Failed to parse GitHub release JSON: {e}").into())
    }

    /// SPEC #2780 v2 Amendment (FR-012): build an [`UpdateState::Available`]
    /// for an arbitrary release tag so the Release Notes window can drive
    /// the existing apply pipeline (update / downgrade / reinstall).
    ///
    /// `latest` in the returned state carries the *requested* version, not the
    /// current running version. For downgrade flows it may be strictly older
    /// than `self.current_version`; the apply pipeline only uses `latest` as a
    /// staging-directory label and progress label, so this is safe.
    pub fn resolve_state_for_version(
        &self,
        version: &str,
        current_exe: Option<&Path>,
    ) -> Result<UpdateState, String> {
        let release = self.fetch_release_by_tag(version)?;
        // Codex review on PR #2917: refuse to stage a payload under the
        // caller's chosen version when the server returned an unparseable
        // or mismatched tag. Matches `check()`'s parse-or-fail behavior so
        // a single permissive code path can't bypass the safety the rest of
        // the apply pipeline assumes.
        let normalized = parse_tag_version(&release.tag_name).ok_or_else(|| {
            format!(
                "Failed to parse release tag as version: {}",
                release.tag_name
            )
        })?;
        let requested = version.trim().trim_start_matches('v');
        let normalized = normalized.to_string();
        if normalized != requested {
            return Err(format!(
                "Release tag mismatch: requested v{requested} but server returned v{normalized}"
            ));
        }

        let platform = Platform::detect();
        let portable_asset_url = platform
            .portable_asset_name()
            .and_then(|name| release.assets.iter().find(|a| a.name == name))
            .map(|a| a.browser_download_url.clone());
        let installer_asset_url = find_installer_asset_url(&platform, &release.assets);
        let asset_url = choose_apply_plan(
            &platform,
            current_exe,
            portable_asset_url.as_deref(),
            installer_asset_url.as_deref(),
        )
        .map(|p| match p {
            ApplyPlan::Portable { url } => url,
            ApplyPlan::Installer { url, .. } => url,
        });

        if asset_url.is_none() {
            return Err(format!(
                "No applicable update asset for v{normalized} on this platform."
            ));
        }

        Ok(UpdateState::Available {
            current: self.current_version.to_string(),
            latest: normalized,
            release_url: release.html_url,
            asset_url,
            checked_at: UtcTimestamp::now(),
        })
    }

    fn is_normal_update_candidate(&self, version: &Version) -> bool {
        *version > self.current_version
            && !load_update_apply_result_in(&self.updates_dir).is_some_and(|result| {
                // The file is one for every gwt of this computer (FR-8211-3).
                !belongs_to_another_install(result.target_exe.as_deref())
                    && result.outcome == UpdateApplyOutcome::Failure
                    && parse_tag_version(&result.to_version).as_ref() == Some(version)
            })
    }

    /// Only the RC channel remembers a prerelease, so a formal channel that
    /// finds one was chosen after that check.
    fn cached_for_another_channel(&self, cache: &UpdateCacheFile) -> bool {
        self.channel == UpdateChannel::Stable
            && cache
                .latest_version
                .as_deref()
                .and_then(|version| Version::parse(version).ok())
                .is_some_and(|version| !version.pre.is_empty())
    }

    fn state_from_cache(&self, cache: &UpdateCacheFile, current_exe: Option<&Path>) -> UpdateState {
        let checked_at = cache.checked_at;

        let Some(latest_str) = cache.latest_version.as_deref() else {
            return UpdateState::UpToDate {
                checked_at: Some(checked_at),
            };
        };
        let Ok(latest_ver) = Version::parse(latest_str) else {
            return UpdateState::UpToDate {
                checked_at: Some(checked_at),
            };
        };

        if self.is_normal_update_candidate(&latest_ver) {
            let release_url = cache.release_url.clone().unwrap_or_else(|| {
                format!(
                    "https://github.com/{}/{}/releases/tag/v{}",
                    self.owner, self.repo, latest_ver
                )
            });

            let platform = Platform::detect();
            let portable = cache
                .portable_asset_url
                .as_deref()
                .or(cache.asset_url.as_deref());
            let installer = cache.installer_asset_url.as_deref();
            let asset_url =
                choose_apply_plan(&platform, current_exe, portable, installer).map(|p| match p {
                    ApplyPlan::Portable { url } => url,
                    ApplyPlan::Installer { url, .. } => url,
                });
            UpdateState::Available {
                current: self.current_version.to_string(),
                latest: latest_ver.to_string(),
                release_url,
                asset_url,
                checked_at,
            }
        } else {
            UpdateState::UpToDate {
                checked_at: Some(checked_at),
            }
        }
    }
}

pub fn internal_apply_update(
    old_pid: u32,
    target_exe: &Path,
    source_exe: &Path,
    args_file: &Path,
) -> Result<(), String> {
    internal_apply_update_with_executor(
        old_pid,
        target_exe,
        source_exe,
        args_file,
        &SystemProcessExecutor,
    )
}

/// SPEC-3014 FR-002: executor-injectable variant of [`internal_apply_update`]
/// (pid-exit probe + post-replace restart spawn).
pub fn internal_apply_update_with_executor(
    old_pid: u32,
    target_exe: &Path,
    source_exe: &Path,
    args_file: &Path,
    executor: &dyn ProcessExecutor,
) -> Result<(), String> {
    log_helper_stages("apply-update", target_exe, || {
        wait_for_pid_exit(old_pid, Duration::from_secs(300), executor)?;
        internal_apply_update_stages(target_exe, source_exe, args_file, executor)
            .inspect_err(|_| reopen_after_failed_apply(target_exe, args_file, executor))
    })
}

/// Issue #3807 (AC-2): the detached helper's outcome is otherwise invisible,
/// so every helper run records `apply_start`, and either the swap stages
/// written by `run` or `fail` with the reason, in the update log.
fn log_helper_stages(
    helper: &str,
    target_exe: &Path,
    run: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let target = target_exe.to_string_lossy();
    log_update_event("apply_start", &[("helper", helper), ("target", &target)]);
    let result = run();
    if let Err(reason) = &result {
        log_update_event(
            "fail",
            &[
                ("phase", "helper_apply"),
                ("helper", helper),
                ("reason", reason),
            ],
        );
    }
    result
}

/// Wrap the irreversible replacement in `swap_start` / `swap_complete`.
fn log_swap<T>(target_exe: &Path, swap: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let target = target_exe.to_string_lossy();
    log_update_event("swap_start", &[("target", &target)]);
    let value = swap()?;
    log_update_event("swap_complete", &[("target", &target)]);
    Ok(value)
}

/// Ask the new gwt and gwtd for their version before they replace the old ones:
/// one that cannot start (a missing library, a broken signature, another
/// architecture) would leave the device without gwt, and nothing would bring
/// the old one back. Only a definite failure counts. A slow answer does not,
/// or a busy device could never update.
fn new_version_starts(new_exe: &Path, executor: &dyn ProcessExecutor) -> Result<(), String> {
    const ANSWER_LIMIT: Duration = Duration::from_secs(30);

    // gwt answers `--version` since v9.185.0. An older one, which a person can
    // still go back to, starts and then ends with this code because it does not
    // know the option. Its gwtd always answered.
    const UNKNOWN_OPTION: i32 = 2;

    for exe in [new_exe.to_path_buf(), companion_binary_path(new_exe)?] {
        let refused = |reason: String| {
            format!(
                "The new version does not start ({}: {reason}); the installed one is kept.",
                exe.display()
            )
        };
        let answer = executor
            .run(
                ProcessRequest::new(&exe)
                    .arg("--version")
                    .mode(ExecutionMode::StatusWithin(ANSWER_LIMIT))
                    .hide_window(true),
            )
            .map_err(refused)?;
        let started = exe == new_exe && answer.code == Some(UNKNOWN_OPTION);
        if !answer.success && !answer.timed_out && !started {
            return Err(refused(answer.status_display));
        }
    }
    Ok(())
}

/// The old gwt has exited to be replaced. When the replacement fails, bring it
/// back: an unattended device would otherwise stay without gwt. The version it
/// reports at startup settles the attempt as failed, so the same update is not
/// applied again (FR-6757-2). `gwt update` returns to its terminal instead.
fn reopen_after_failed_apply(target_exe: &Path, args_file: &Path, executor: &dyn ProcessExecutor) {
    let Ok(args) = UpdateManager::read_restart_args_file(args_file) else {
        return;
    };
    if is_cli_update_restart(&args) || !target_exe.exists() {
        return;
    }
    let target = target_exe.to_string_lossy();
    match executor.run(
        ProcessRequest::new(target_exe)
            .args(&args)
            .mode(ExecutionMode::Spawn),
    ) {
        Ok(_) => log_update_event("reopened_previous", &[("target", &target)]),
        Err(error) => log_update_event(
            "fail",
            &[
                ("phase", "reopen_previous"),
                ("target", &target),
                ("reason", &error.to_string()),
            ],
        ),
    }
}

fn internal_apply_update_stages(
    target_exe: &Path,
    source_exe: &Path,
    args_file: &Path,
    executor: &dyn ProcessExecutor,
) -> Result<(), String> {
    let args = UpdateManager::read_restart_args_file(args_file)?;
    let cli_marker = owned_cli_update_marker(&args)?;
    log_swap(target_exe, || {
        new_version_starts(source_exe, executor)?;
        replace_bundle_executables(target_exe, source_exe)
    })?;
    finish_cli_update_apply(cli_marker)?;

    executor
        .run(
            ProcessRequest::new(target_exe)
                .args(&args)
                .mode(ExecutionMode::Spawn),
        )
        .map_err(|e| format!("Failed to restart: {e}"))?;
    Ok(())
}

pub fn internal_run_installer(
    old_pid: u32,
    target_exe: &Path,
    installer: &Path,
    installer_kind: InstallerKind,
    args_file: &Path,
) -> Result<(), String> {
    internal_run_installer_with_executor(
        old_pid,
        target_exe,
        installer,
        installer_kind,
        args_file,
        &SystemProcessExecutor,
    )
}

/// SPEC-3014 FR-002: executor-injectable variant of [`internal_run_installer`]
/// (pid-exit probe + privileged installer flow + restart spawn).
pub fn internal_run_installer_with_executor(
    old_pid: u32,
    target_exe: &Path,
    installer: &Path,
    installer_kind: InstallerKind,
    args_file: &Path,
    executor: &dyn ProcessExecutor,
) -> Result<(), String> {
    log_helper_stages("run-installer", target_exe, || {
        wait_for_pid_exit(old_pid, Duration::from_secs(300), executor)?;
        internal_run_installer_stages(target_exe, installer, installer_kind, args_file, executor)
            .inspect_err(|_| reopen_after_failed_apply(target_exe, args_file, executor))
    })
}

fn internal_run_installer_stages(
    target_exe: &Path,
    installer: &Path,
    installer_kind: InstallerKind,
    args_file: &Path,
    executor: &dyn ProcessExecutor,
) -> Result<(), String> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        let restart = UpdateManager::read_restart_args_file_config(args_file)?;
        let cli_marker = owned_cli_update_marker(&restart.args)?;
        let automatic_refusal = prepared_payload_automatic_apply_refusal(
            &PreparedPayload::Installer {
                path: installer.to_path_buf(),
                kind: installer_kind,
            },
            target_exe,
        );
        if !restart.allow_elevation {
            if let Some(reason) = &automatic_refusal {
                return Err(format!(
                    "Automatic update requires elevated permissions or a verified per-user installation: {reason}; apply it manually."
                ));
            }
        }
        #[cfg(target_os = "windows")]
        let mut os_restart_required = false;
        let restart_exe = log_swap(target_exe, || -> Result<PathBuf, String> {
            Ok(match installer_kind {
                InstallerKind::MacDmg => {
                    #[cfg(target_os = "macos")]
                    {
                        let target_app = run_macos_dmg_installer_with_privileges(
                            installer,
                            target_exe,
                            restart.allow_elevation,
                            executor,
                            &run_shell_with_admin_privileges,
                        )?;
                        app_bundle_executable_path(&target_app, target_exe)
                            .unwrap_or_else(|| target_exe.to_path_buf())
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        return Err("mac_dmg installer can only run on macOS".to_string());
                    }
                }
                InstallerKind::MacPkg => {
                    #[cfg(target_os = "macos")]
                    {
                        run_macos_pkg_installer_with_privileges(
                            installer,
                            &run_shell_with_admin_privileges,
                        )?;
                        resolve_macos_restart_executable(
                            Path::new("/Applications"),
                            target_exe,
                            None,
                        )
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        return Err("mac_pkg installer can only run on macOS".to_string());
                    }
                }
                InstallerKind::WindowsMsi => {
                    #[cfg(target_os = "windows")]
                    {
                        // Recheck after the parent exits. Automatic apply must never
                        // opt into UAC or the explicit legacy migration path.
                        let installed = run_windows_msi_with_eligibility(
                            installer,
                            restart.allow_elevation,
                            automatic_refusal.map_or(Ok(()), Err),
                            executor,
                        )?;
                        os_restart_required = installed == MsiOutcome::OsRestartRequired;
                        resolve_windows_restart_executable(target_exe)
                    }
                    #[cfg(not(target_os = "windows"))]
                    {
                        return Err("windows_msi installer can only run on Windows".to_string());
                    }
                }
            })
        })?;

        let restart_exe = fs::canonicalize(&restart_exe).unwrap_or(restart_exe);
        finish_cli_update_apply(cli_marker)?;
        #[cfg(target_os = "windows")]
        if os_restart_required {
            // The install itself is complete, so gwt opens again either way.
            if let Err(error) = record_os_restart_required(target_exe) {
                log_update_event(
                    "fail",
                    &[("stage", "os_restart_required"), ("reason", &error)],
                );
            }
        }
        executor
            .run(
                ProcessRequest::new(&restart_exe)
                    .args(&restart.args)
                    .mode(ExecutionMode::Spawn),
            )
            .map_err(|e| format!("Failed to restart: {e}"))?;
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (target_exe, installer, installer_kind, args_file, executor);
        Err("installer updates are not supported on this platform".to_string())
    }
}

fn is_cli_update_restart(args: &[String]) -> bool {
    args.first().map(String::as_str) == Some("update")
}

fn owned_cli_update_marker(args: &[String]) -> Result<Option<UpdateResumeMarker>, String> {
    if !is_cli_update_restart(args) {
        return Ok(None);
    }
    // The helper waits for its parent to exit before reading the marker.
    // If the parent could not save our PID, stop before touching the payload.
    load_update_resume_marker()
        .filter(|marker| {
            is_cli_update_restart(&marker.restart_args)
                && marker.helper_pid == Some(std::process::id())
        })
        .map(Some)
        .ok_or_else(|| "The CLI update helper does not own the resume marker".to_string())
}

fn finish_cli_update_apply(marker: Option<UpdateResumeMarker>) -> Result<(), String> {
    let Some(mut marker) = marker else {
        return Ok(());
    };
    let _lock = wait_for_pending_update_manifest_lock(&pending_update_dir())?;
    if load_update_resume_marker().as_ref() != Some(&marker) {
        return Err("The CLI update resume marker changed while applying the payload".to_string());
    }
    // The restarted binary can now settle even if this helper is still exiting.
    marker.helper_pid = None;
    persist_update_resume_marker(&marker)
}

/// File name for the self-copy spawned to apply an update (#3018).
///
/// The Windows name must not contain UAC installer-detection keywords
/// ("update", "setup", "install", "patch"): gwt.exe spawns this copy via
/// CreateProcess, which cannot elevate, so a keyword match on a
/// manifest-less executable fails with ERROR_ELEVATION_REQUIRED (os error
/// 740) on machines where EnableInstallerDetection is on (Windows Home
/// default). macOS shows the file name in the window that asks for an
/// administrator, so there it reads as a name (installer-and-update FR-081).
fn helper_file_name(os: &str, current_exe_file_name: Option<&str>) -> String {
    match os {
        "windows" => "gwt-restart-helper.exe".to_string(),
        "macos" => "GWT Update Helper".to_string(),
        _ => format!("{}.update-helper", current_exe_file_name.unwrap_or("gwt")),
    }
}

fn read_cache(path: &Path) -> Result<UpdateCacheFile, String> {
    let bytes = fs::read(path).map_err(|e| format!("Failed to read update cache: {e}"))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("Failed to parse update cache: {e}"))
}

fn write_cache(path: &Path, cache: &UpdateCacheFile) -> Result<(), String> {
    gwt_config::home::assert_test_path(path);
    let parent = path
        .parent()
        .ok_or_else(|| "Invalid update cache path".to_string())?;
    fs::create_dir_all(parent).map_err(|e| format!("Failed to create cache dir: {e}"))?;
    write_json_atomic(path, cache).map_err(|e| format!("Failed to write update cache: {e}"))
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    gwt_config::home::assert_test_path(path);
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("invalid path"))?;
    let tmp = parent.join(format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("update"),
        uuid::Uuid::new_v4()
    ));
    gwt_config::home::assert_test_path(&tmp);
    let bytes = serde_json::to_vec(value).map_err(|e| io::Error::other(e.to_string()))?;
    let result = fs::write(&tmp, bytes).and_then(|()| {
        let _ = fs::remove_file(path); // Remove existing file first (needed on Windows)
        fs::rename(&tmp, path)
    });
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn parse_tag_version(tag: &str) -> Option<Version> {
    let trimmed = tag.trim();
    let v = trimmed.strip_prefix('v').unwrap_or(trimmed);
    Version::parse(v).ok()
}

/// Extract the asset filename from a release URL. Used by Phase 19
/// download-progress broadcasts to populate `BackendEvent::UpdateProgress.asset`
/// so the modal can show "Downloading gwt-macos-arm64.tar.gz".
pub fn asset_name_from_url(url: &str) -> Option<String> {
    url.split('/')
        .next_back()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(std::string::ToString::to_string)
}

fn find_installer_asset_url(platform: &Platform, assets: &[GitHubAsset]) -> Option<String> {
    match platform.os.as_str() {
        "macos" => {
            if let Some(asset_name) =
                crate::release_contract::installer_asset_name(&platform.os, &platform.arch)
            {
                if let Some(asset) = assets
                    .iter()
                    .find(|a| a.name.eq_ignore_ascii_case(&asset_name))
                {
                    return Some(asset.browser_download_url.clone());
                }
            }

            // Legacy release flow: prefer an architecture-specific DMG if a
            // previous release used a versioned name such as
            // `gwt_7.1.0_aarch64.dmg`.
            if let Some(asset) = assets.iter().find(|a| {
                let lower = a.name.to_ascii_lowercase();
                lower.ends_with(".dmg") && asset_matches_arch(&lower, &platform.arch)
            }) {
                return Some(asset.browser_download_url.clone());
            }

            // Compatibility for releases before the arch-specific GUI
            // installer contract. Keep this below arch-specific lookup so
            // Apple Silicon hosts never prefer a universal app when the
            // arm64-only DMG is present.
            if let Some(asset) = assets.iter().find(|a| {
                let lower = a.name.to_ascii_lowercase();
                lower.ends_with(".dmg") && lower.contains("universal")
            }) {
                return Some(asset.browser_download_url.clone());
            }

            // Legacy release flow fallback: signed PKG with old naming.
            if let Some(artifact) = platform.artifact() {
                let legacy_pkg_name = format!("gwt-{artifact}.pkg");
                if let Some(asset) = assets.iter().find(|a| a.name == legacy_pkg_name) {
                    return Some(asset.browser_download_url.clone());
                }
            }

            if let Some(asset) = assets.iter().find(|a| {
                let lower = a.name.to_ascii_lowercase();
                lower.ends_with(".dmg") && !asset_name_mentions_known_arch(&lower)
            }) {
                return Some(asset.browser_download_url.clone());
            }

            assets
                .iter()
                .find(|a| a.name.to_ascii_lowercase().ends_with(".pkg"))
                .map(|a| a.browser_download_url.clone())
        }
        "windows" => {
            if let Some(asset_name) =
                crate::release_contract::installer_asset_name(&platform.os, &platform.arch)
            {
                if let Some(asset) = assets
                    .iter()
                    .find(|a| a.name.eq_ignore_ascii_case(&asset_name))
                {
                    return Some(asset.browser_download_url.clone());
                }
            }

            // Legacy naming fallback.
            if let Some(asset) = assets
                .iter()
                .find(|a| a.name.eq_ignore_ascii_case("gwt-wix-windows-x86_64.msi"))
            {
                return Some(asset.browser_download_url.clone());
            }

            if let Some(asset) = assets
                .iter()
                .find(|a| a.name.eq_ignore_ascii_case("gwt-windows-x86_64.msi"))
            {
                return Some(asset.browser_download_url.clone());
            }

            if let Some(asset) = assets.iter().find(|a| {
                let lower = a.name.to_ascii_lowercase();
                lower.ends_with(".msi") && asset_matches_arch(&lower, &platform.arch)
            }) {
                return Some(asset.browser_download_url.clone());
            }

            assets
                .iter()
                .find(|a| a.name.to_ascii_lowercase().ends_with(".msi"))
                .map(|a| a.browser_download_url.clone())
        }
        _ => None,
    }
}

fn asset_matches_arch(asset_name_lower: &str, arch: &str) -> bool {
    match arch {
        "aarch64" => asset_name_lower.contains("aarch64") || asset_name_lower.contains("arm64"),
        "x86_64" => {
            asset_name_lower.contains("x86_64")
                || asset_name_lower.contains("x64")
                || asset_name_lower.contains("amd64")
        }
        _ => true,
    }
}

fn asset_name_mentions_known_arch(asset_name_lower: &str) -> bool {
    ["aarch64", "arm64", "x86_64", "x64", "amd64", "universal"]
        .iter()
        .any(|needle| asset_name_lower.contains(needle))
}

fn installer_kind_for_url(platform: &Platform, installer_url: &str) -> Option<InstallerKind> {
    let lower = installer_url.to_ascii_lowercase();
    match platform.os.as_str() {
        "macos" if lower.ends_with(".dmg") => Some(InstallerKind::MacDmg),
        "macos" if lower.ends_with(".pkg") => Some(InstallerKind::MacPkg),
        "windows" if lower.ends_with(".msi") => Some(InstallerKind::WindowsMsi),
        _ => None,
    }
}

fn normalize_windows_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn windows_paths_equal(lhs: &Path, rhs: &Path) -> bool {
    normalize_windows_path(lhs) == normalize_windows_path(rhs)
}

fn windows_per_user_install_executable(target_exe: &Path) -> Option<PathBuf> {
    let file_name = target_exe.file_name()?;
    crate::env::var_os("LOCALAPPDATA").map(|root| {
        PathBuf::from(root)
            .join("Programs")
            .join("GWT")
            .join(file_name)
    })
}

fn is_windows_per_user_install_executable(current_exe: &Path) -> bool {
    windows_per_user_install_executable(current_exe)
        .is_some_and(|expected| windows_paths_equal(&expected, current_exe))
}

fn is_windows_legacy_program_files_executable(current_exe: &Path) -> bool {
    let normalized = normalize_windows_path(current_exe);
    normalized.ends_with("\\gwt\\gwt.exe")
        && (normalized.contains("\\program files\\")
            || normalized.contains("\\program files (x86)\\"))
}

fn windows_should_prefer_installer(current_exe: &Path) -> bool {
    is_windows_per_user_install_executable(current_exe)
        || is_windows_legacy_program_files_executable(current_exe)
}

fn choose_apply_plan(
    platform: &Platform,
    current_exe: Option<&Path>,
    portable_url: Option<&str>,
    installer_url: Option<&str>,
) -> Option<ApplyPlan> {
    if platform.os == "windows" {
        if let (Some(current_exe), Some(url)) = (current_exe, installer_url) {
            if windows_should_prefer_installer(current_exe) {
                if let Some(kind) = installer_kind_for_url(platform, url) {
                    return Some(ApplyPlan::Installer {
                        url: url.to_string(),
                        kind,
                    });
                }
            }
        }
    }

    let running_from_app_bundle =
        current_exe.and_then(app_bundle_from_executable).is_some() || current_exe.is_none();
    let writable = current_exe
        .and_then(|p| p.parent())
        .and_then(|dir| is_dir_writable(dir).ok())
        .unwrap_or(true);

    choose_apply_plan_with_writable(
        platform,
        running_from_app_bundle,
        writable,
        portable_url,
        installer_url,
    )
}

fn choose_apply_plan_with_writable(
    platform: &Platform,
    running_from_app_bundle: bool,
    writable: bool,
    portable_url: Option<&str>,
    installer_url: Option<&str>,
) -> Option<ApplyPlan> {
    // macOS: prefer installer when available to preserve codesign/notarization integrity.
    if platform.os == "macos" {
        if running_from_app_bundle {
            if let Some(url) = installer_url {
                if let Some(kind) = installer_kind_for_url(platform, url) {
                    return Some(ApplyPlan::Installer {
                        url: url.to_string(),
                        kind,
                    });
                }
            }
        } else if writable {
            if let Some(url) = portable_url {
                return Some(ApplyPlan::Portable {
                    url: url.to_string(),
                });
            }
        }
    }

    // If we cannot replace in-place, prefer installer when available.
    if !writable {
        if let Some(url) = installer_url {
            if let Some(kind) = installer_kind_for_url(platform, url) {
                return Some(ApplyPlan::Installer {
                    url: url.to_string(),
                    kind,
                });
            }
        }
        return None;
    }

    if let Some(url) = portable_url {
        return Some(ApplyPlan::Portable {
            url: url.to_string(),
        });
    }

    if let Some(url) = installer_url {
        if let Some(kind) = installer_kind_for_url(platform, url) {
            return Some(ApplyPlan::Installer {
                url: url.to_string(),
                kind,
            });
        }
    }

    None
}

fn is_dir_writable(dir: &Path) -> Result<bool, String> {
    let _ = fs::create_dir_all(dir);
    let probe = dir.join(format!(".gwt_write_probe_{}", std::process::id()));
    let result = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .map(|_| true)
        .or_else(|e| {
            if matches!(e.kind(), io::ErrorKind::PermissionDenied) {
                Ok(false)
            } else {
                Err(e)
            }
        })
        .map_err(|e| format!("Failed to probe dir writability: {e}"))?;
    if result {
        let _ = fs::remove_file(&probe);
    }
    Ok(result)
}

fn extract_archive(archive_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let name = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_string();

    if name.ends_with(".tar.gz") {
        let file =
            fs::File::open(archive_path).map_err(|e| format!("Failed to open archive: {e}"))?;
        let decoder = GzDecoder::new(file);
        let mut archive = tar::Archive::new(decoder);
        archive
            .unpack(dest_dir)
            .map_err(|e| format!("Failed to unpack tar.gz: {e}"))?;
        return Ok(());
    }

    if name.ends_with(".zip") {
        let file =
            fs::File::open(archive_path).map_err(|e| format!("Failed to open archive: {e}"))?;
        let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("Failed to read zip: {e}"))?;
        zip.extract(dest_dir)
            .map_err(|e| format!("Failed to extract zip: {e}"))?;
        return Ok(());
    }

    Err(format!("Unsupported archive format: {name}"))
}

fn find_extracted_binary(extract_dir: &Path, binary_name: &str) -> Result<Option<PathBuf>, String> {
    // Expected layout: dist/gwt-<artifact>/<binary>
    let mut candidates = Vec::<PathBuf>::new();
    for entry in fs::read_dir(extract_dir).map_err(|e| format!("Failed to read dir: {e}"))? {
        let entry = entry.map_err(|e| format!("Failed to read dir entry: {e}"))?;
        let path = entry.path();
        if path.is_dir() {
            candidates.push(path.join(binary_name));
        } else if path.file_name().and_then(|n| n.to_str()) == Some(binary_name) {
            candidates.push(path);
        }
    }

    for c in candidates {
        if c.exists() {
            return Ok(Some(c));
        }
    }

    // Fallback: deep search.
    let mut stack = vec![extract_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        // Ignore unreadable directories and continue searching other paths.
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };

        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().and_then(|n| n.to_str()) == Some(binary_name) {
                return Ok(Some(path));
            }
        }
    }

    Ok(None)
}

fn find_extracted_bundle_binaries(
    extract_dir: &Path,
    primary_binary_name: &str,
) -> Result<(PathBuf, PathBuf), String> {
    let Some(primary_path) = find_extracted_binary(extract_dir, primary_binary_name)? else {
        return Err(format!(
            "Extracted payload does not contain expected binary: {primary_binary_name}"
        ));
    };

    let daemon_binary_name = companion_binary_name(primary_binary_name);
    let Some(daemon_path) = find_extracted_binary(extract_dir, &daemon_binary_name)? else {
        return Err(format!(
            "Extracted payload does not contain expected daemon binary: {daemon_binary_name}"
        ));
    };

    Ok((primary_path, daemon_path))
}

fn ensure_executable(_path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = _path;
        let mode = fs::metadata(path)
            .ok()
            .map(|m| m.permissions().mode())
            .unwrap_or(0o755);
        let mut perms = fs::metadata(path)
            .map_err(|e| format!("Failed to read metadata: {e}"))?
            .permissions();
        perms.set_mode(mode | 0o111);
        let _ = fs::set_permissions(path, perms);
    }
    Ok(())
}

fn wait_for_pid_exit(
    pid: u32,
    timeout: Duration,
    executor: &dyn ProcessExecutor,
) -> Result<(), String> {
    let started = std::time::Instant::now();
    while is_process_running(pid, executor) {
        if started.elapsed() > timeout {
            return Err(format!("Timed out waiting for process {pid} to exit"));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

/// Build the platform-appropriate "is this PID alive?" probe.
///
/// `windows == true` selects the PowerShell `Get-Process` probe (hidden
/// window, `status()` semantics, matching the pre-seam `hidden_command`
/// usage); otherwise `kill -0` with captured output. Both request shapes are
/// platform-independent so the cross-OS branch logic stays testable anywhere
/// (SPEC-3014 acceptance scenario 1).
fn process_probe_request(pid: u32, windows: bool) -> ProcessRequest {
    if windows {
        let script = format!(
            "if (Get-Process -Id {pid} -ErrorAction SilentlyContinue) {{ exit 0 }} else {{ exit 1 }}"
        );
        ProcessRequest::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .mode(ExecutionMode::Status)
            .hide_window(true)
    } else {
        ProcessRequest::new("kill")
            .args(["-0", &pid.to_string()])
            .mode(ExecutionMode::Capture)
    }
}

fn is_process_running(pid: u32, executor: &dyn ProcessExecutor) -> bool {
    executor
        .run(process_probe_request(pid, cfg!(target_os = "windows")))
        .map(|output| output.success)
        .unwrap_or(false)
}

#[cfg(any(test, target_os = "macos"))]
fn sh_single_quote(s: &str) -> String {
    if s.is_empty() {
        return "''".to_string();
    }
    let escaped = s.replace('\'', "'\\''");
    format!("'{escaped}'")
}

#[cfg(any(test, target_os = "macos"))]
fn escape_applescript_string(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\"', "\\\"")
}

/// Runs one shell command with the administrator's permission. gwt alone writes
/// the command; no caller outside this file can supply one.
#[cfg(any(test, target_os = "macos"))]
type Elevate<'a> = &'a dyn Fn(&str) -> Result<(), String>;

#[cfg(any(test, target_os = "macos"))]
fn admin_applescript(shell_cmd: &str) -> String {
    format!(
        "do shell script \"{}\" with prompt \"gwt needs an administrator to replace the installed version with the new one.\" with administrator privileges",
        escape_applescript_string(shell_cmd)
    )
}

/// macOS names the asking process in its window, so the script runs in this
/// process and not in `osascript`, which nobody can tie to gwt
/// (installer-and-update FR-078, FR-081). Call on the main thread.
#[cfg(target_os = "macos")]
fn run_shell_with_admin_privileges(shell_cmd: &str) -> Result<(), String> {
    use objc2::{msg_send, rc::Retained, runtime::AnyObject, AnyThread};
    use objc2_foundation::{
        NSAppleEventDescriptor, NSAppleScript, NSAppleScriptErrorMessage, NSAppleScriptErrorNumber,
        NSDictionary, NSNumber, NSString,
    };

    let source = NSString::from_str(&admin_applescript(shell_cmd));
    let script = NSAppleScript::initWithSource(NSAppleScript::alloc(), &source)
        .ok_or("macOS could not read the install command")?;
    let mut error: Option<Retained<NSDictionary<NSString, AnyObject>>> = None;
    // The crate's own method panics on the nil that a failed script returns.
    // SAFETY: the types are those of `-[NSAppleScript executeAndReturnError:]`,
    // `error` outlives the call, and the update helper has no other thread
    // that uses AppleScript.
    let result: Option<Retained<NSAppleEventDescriptor>> =
        unsafe { msg_send![&script, executeAndReturnError: &mut error] };
    if result.is_some() {
        return Ok(());
    }
    let Some(error) = error else {
        return Err(admin_failure(None, None));
    };
    // SAFETY: both keys are constant strings of Foundation.
    let (number, message) = unsafe { (NSAppleScriptErrorNumber, NSAppleScriptErrorMessage) };
    let number = error
        .objectForKey(number)
        .and_then(|value| value.downcast::<NSNumber>().ok())
        .map(|value| value.as_i64());
    let message = error
        .objectForKey(message)
        .and_then(|value| value.downcast::<NSString>().ok())
        .map(|value| value.to_string());
    Err(admin_failure(number, message.as_deref()))
}

/// What the update record says when the command did not run or failed. There is
/// no second way to ask: the installed version stays as it is (FR-082).
#[cfg(any(test, target_os = "macos"))]
fn admin_failure(number: Option<i64>, message: Option<&str>) -> String {
    const USER_CANCELED: i64 = -128;
    if number == Some(USER_CANCELED) {
        return "The administrator's permission was not given, so the installed version was kept."
            .into();
    }
    let detail = message.unwrap_or("macOS gave no reason");
    match number {
        Some(number) => format!("The install command failed ({number}): {detail}"),
        None => format!("The install command failed: {detail}"),
    }
}

fn app_bundle_from_executable(target_exe: &Path) -> Option<PathBuf> {
    target_exe
        .ancestors()
        .find(|p| p.extension() == Some(OsStr::new("app")))
        .map(Path::to_path_buf)
}

#[cfg(any(test, target_os = "macos"))]
fn app_bundle_executable_path(app_bundle: &Path, target_exe: &Path) -> Option<PathBuf> {
    let contents_dir = app_bundle.join("Contents").join("MacOS");
    if let Some(file_name) = target_exe.file_name() {
        let candidate = contents_dir.join(file_name);
        if candidate.exists() {
            return Some(candidate);
        }
    }

    let mut entries = fs::read_dir(&contents_dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect::<Vec<_>>();
    entries.sort();
    entries.into_iter().next()
}

#[cfg(any(test, target_os = "macos"))]
fn find_matching_app_bundle(root: &Path, target_exe: &Path) -> Option<PathBuf> {
    let expected_name = target_exe.file_name()?;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if path.extension() == Some(OsStr::new("app")) {
                if path
                    .join("Contents")
                    .join("MacOS")
                    .join(expected_name)
                    .exists()
                {
                    return Some(path);
                }
                continue;
            }
            stack.push(path);
        }
    }
    None
}

#[cfg(any(test, target_os = "macos"))]
fn resolve_macos_restart_executable(
    applications_dir: &Path,
    target_exe: &Path,
    preferred_bundle_name: Option<&OsStr>,
) -> PathBuf {
    if let Some(bundle_name) = preferred_bundle_name {
        let preferred_bundle = applications_dir.join(bundle_name);
        if let Some(restart_exe) = app_bundle_executable_path(&preferred_bundle, target_exe) {
            return restart_exe;
        }
    }
    if let Some(bundle) = find_matching_app_bundle(applications_dir, target_exe) {
        if let Some(restart_exe) = app_bundle_executable_path(&bundle, target_exe) {
            return restart_exe;
        }
    }
    target_exe.to_path_buf()
}

#[cfg(any(test, target_os = "windows"))]
fn resolve_windows_restart_executable(target_exe: &Path) -> PathBuf {
    if let Some(preferred) = windows_per_user_install_executable(target_exe) {
        if preferred.exists() {
            return preferred;
        }
    }
    target_exe.to_path_buf()
}

#[cfg(any(test, target_os = "macos"))]
fn build_macos_dmg_install_shell_cmd(
    source_app: &Path,
    target_app: &Path,
    temp_app: &Path,
    backup_app: &Path,
) -> String {
    let source = sh_single_quote(&source_app.to_string_lossy());
    let target = sh_single_quote(&target_app.to_string_lossy());
    let temp = sh_single_quote(&temp_app.to_string_lossy());
    let backup = sh_single_quote(&backup_app.to_string_lossy());
    format!(
        "set -e\n\
         /bin/rm -rf {temp} {backup}\n\
         /usr/bin/ditto {source} {temp}\n\
         if [ -e {target} ]; then\n\
           /bin/mv {target} {backup}\n\
         fi\n\
         if ! /bin/mv {temp} {target}; then\n\
           if [ -e {backup} ] && [ ! -e {target} ]; then\n\
             /bin/mv {backup} {target} || true\n\
           fi\n\
           /bin/rm -rf {temp}\n\
           exit 1\n\
         fi\n\
         /bin/rm -rf {backup}"
    )
}

#[cfg(any(test, target_os = "macos"))]
fn macos_swap_bundle_paths(target_app: &Path) -> Result<(PathBuf, PathBuf), String> {
    let parent = target_app
        .parent()
        .ok_or_else(|| "Target app bundle path has no parent dir".to_string())?;
    let stem = target_app
        .file_stem()
        .and_then(OsStr::to_str)
        .unwrap_or("gwt");
    let pid = std::process::id();
    let temp_app = parent.join(format!(".{stem}.gwt-update-{pid}.new.app"));
    let backup_app = parent.join(format!(".{stem}.gwt-update-{pid}.old.app"));
    Ok((temp_app, backup_app))
}

#[cfg(any(test, target_os = "macos"))]
fn find_first_app_bundle(root: &Path) -> Result<Option<PathBuf>, String> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).map_err(|e| format!("Failed to read dir: {e}"))? {
            let entry = entry.map_err(|e| format!("Failed to read dir entry: {e}"))?;
            let path = entry.path();
            if path.is_dir() {
                if path.extension() == Some(OsStr::new("app")) {
                    return Ok(Some(path));
                }
                stack.push(path);
            }
        }
    }
    Ok(None)
}

#[cfg(any(test, target_os = "macos"))]
fn run_macos_pkg_installer_with_privileges(
    installer: &Path,
    elevate: Elevate<'_>,
) -> Result<(), String> {
    let installer_path = installer.to_string_lossy().to_string();
    let shell_cmd = format!(
        "/usr/sbin/installer -pkg {} -target /",
        sh_single_quote(&installer_path)
    );
    elevate(&shell_cmd)
}

#[cfg(any(test, target_os = "macos"))]
fn run_macos_dmg_installer_with_privileges(
    installer: &Path,
    target_exe: &Path,
    allow_elevation: bool,
    executor: &dyn ProcessExecutor,
    elevate: Elevate<'_>,
) -> Result<PathBuf, String> {
    let mount_dir = std::env::temp_dir().join(format!("gwt-update-dmg-{}", std::process::id()));
    let _ = fs::remove_dir_all(&mount_dir);
    fs::create_dir_all(&mount_dir).map_err(|e| format!("Failed to create mount dir: {e}"))?;

    let attach_output = executor
        .run(
            ProcessRequest::new("hdiutil")
                .arg("attach")
                .arg(installer)
                .arg("-nobrowse")
                .arg("-readonly")
                .arg("-mountpoint")
                .arg(&mount_dir)
                .mode(ExecutionMode::Status),
        )
        .map_err(|e| format!("Failed to mount dmg: {e}"))?;
    if !attach_output.success {
        let _ = fs::remove_dir_all(&mount_dir);
        return Err(format!(
            "hdiutil attach exited with {}",
            attach_output.status_display
        ));
    }

    let install_result: Result<PathBuf, String> = (|| {
        let source_app = find_first_app_bundle(&mount_dir)?
            .ok_or_else(|| "Mounted dmg does not contain an .app bundle".to_string())?;
        let source_name = source_app
            .file_name()
            .ok_or_else(|| "Mounted app bundle has an invalid name".to_string())?;
        let target_app = app_bundle_from_executable(target_exe)
            .unwrap_or_else(|| PathBuf::from("/Applications").join(source_name));
        let (temp_app, backup_app) = macos_swap_bundle_paths(&target_app)?;
        let new_exe = app_bundle_executable_path(&source_app, target_exe)
            .ok_or_else(|| "Mounted app bundle has no gwt executable".to_string())?;
        new_version_starts(&new_exe, executor)?;

        let shell_cmd =
            build_macos_dmg_install_shell_cmd(&source_app, &target_app, &temp_app, &backup_app);
        if macos_bundle_requires_elevation(&target_app) {
            if !allow_elevation {
                return Err(
                    "Automatic update requires elevated permissions; apply it manually."
                        .to_string(),
                );
            }
            elevate(&shell_cmd)?;
        } else {
            let output = executor
                .run(ProcessRequest::new("/bin/sh").arg("-c").arg(shell_cmd))
                .map_err(|e| format!("Failed to run dmg install command: {e}"))?;
            if !output.success {
                return Err(format!(
                    "DMG install command exited with {}",
                    output.status_display
                ));
            }
        }
        Ok(target_app)
    })();

    let detached = executor
        .run(
            ProcessRequest::new("hdiutil")
                .arg("detach")
                .arg(&mount_dir)
                .arg("-force")
                .mode(ExecutionMode::Status),
        )
        .map_err(|e| e.to_string())
        .and_then(|output| {
            output
                .success
                .then_some(())
                .ok_or_else(|| format!("exited with {}", output.status_display))
        });
    // A mount left behind changes nothing about the result: an installed
    // bundle must still restart, and an install failure keeps its own reason.
    if let Err(reason) = detached {
        log_update_event(
            "warn",
            &[("stage", "dmg_detach"), ("reason", reason.as_str())],
        );
    }
    let _ = fs::remove_dir_all(&mount_dir);
    install_result
}

#[cfg(any(test, target_os = "windows"))]
fn windows_msi_argument_list(installer: &Path) -> Vec<String> {
    vec![
        "/i".to_string(),
        installer.to_string_lossy().to_string(),
        "/passive".to_string(),
        "/norestart".to_string(),
        "GWT_ALLOW_LEGACY_MIGRATION=1".to_string(),
    ]
}

#[cfg(any(test, target_os = "windows"))]
fn run_windows_msi_with_eligibility(
    installer: &Path,
    allow_elevation: bool,
    eligibility: Result<(), String>,
    executor: &dyn ProcessExecutor,
) -> Result<MsiOutcome, String> {
    if let Err(reason) = eligibility {
        return if allow_elevation {
            run_windows_msi_with_uac(installer, executor)
        } else {
            Err(format!("{reason}; update stays staged for manual apply."))
        };
    }
    let output = executor
        .run(
            ProcessRequest::new("msiexec.exe")
                .arg("/i")
                .arg(installer)
                .args(["/quiet", "/norestart"])
                .hide_window(true)
                .mode(ExecutionMode::Status),
        )
        .map_err(|err| format!("Failed to run msiexec: {err}"))?;
    msi_outcome(&output)
}

#[cfg(any(test, target_os = "windows"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MsiOutcome {
    Installed,
    /// ERROR_SUCCESS_REBOOT_REQUIRED: a completed install whose files Windows
    /// swaps when it restarts. /norestart leaves that to the person.
    OsRestartRequired,
}

#[cfg(any(test, target_os = "windows"))]
fn msi_outcome(output: &crate::process_executor::ProcessOutput) -> Result<MsiOutcome, String> {
    match output.code {
        Some(3010) => Ok(MsiOutcome::OsRestartRequired),
        _ if output.success => Ok(MsiOutcome::Installed),
        _ => Err(format!("msiexec exited with {}", output.status_display)),
    }
}

#[cfg(any(test, target_os = "windows"))]
fn run_windows_msi_with_uac(
    installer: &Path,
    executor: &dyn ProcessExecutor,
) -> Result<MsiOutcome, String> {
    // Trigger UAC for msiexec via PowerShell, and hand its exit code on. A
    // declined prompt must stop the script, or it would exit with success.
    let arg_list = windows_msi_argument_list(installer)
        .into_iter()
        .map(|arg| format!("'{}'", arg.replace('\'', "''")))
        .collect::<Vec<_>>()
        .join(", ");
    let args = format!(
        "$ErrorActionPreference = 'Stop'; \
         $msi = Start-Process msiexec.exe -Verb RunAs -Wait -PassThru -ArgumentList @({arg_list}); \
         exit $msi.ExitCode"
    );
    let output = executor
        .run(
            ProcessRequest::new("powershell")
                .arg("-NoProfile")
                .arg("-Command")
                .arg(args)
                .mode(ExecutionMode::Status),
        )
        .map_err(|e| format!("Failed to run msiexec: {e}"))?;
    msi_outcome(&output)
}

#[derive(Debug, Clone)]
struct PlannedReplacement {
    target: PathBuf,
    backup: PathBuf,
    tmp: PathBuf,
    had_target: bool,
}

fn replace_bundle_executables(target_exe: &Path, source_exe: &Path) -> Result<(), String> {
    let target_daemon = companion_binary_path(target_exe)?;
    let source_daemon = companion_binary_path(source_exe)?;
    replace_executables_with_retry(&[
        (target_daemon.as_path(), source_daemon.as_path()),
        (target_exe, source_exe),
    ])
}

fn replace_executables_with_retry(pairs: &[(&Path, &Path)]) -> Result<(), String> {
    // Windows: file replacement can fail while the parent app is still shutting down.
    const MAX_RETRIES: usize = 200;
    const SLEEP_MS: u64 = 50;

    for attempt in 0..MAX_RETRIES {
        let replacements = stage_replacement_plan(pairs)?;
        match apply_replacement_plan(&replacements) {
            Ok(()) => return Ok(()),
            Err(e) => {
                if attempt + 1 == MAX_RETRIES {
                    return Err(e);
                }
                std::thread::sleep(Duration::from_millis(SLEEP_MS));
            }
        }
    }

    Err("Failed to replace executable".to_string())
}

fn companion_binary_name(primary_binary_name: &str) -> String {
    if primary_binary_name.ends_with(".exe") {
        "gwtd.exe".to_string()
    } else {
        "gwtd".to_string()
    }
}

fn companion_binary_path(primary_binary_path: &Path) -> Result<PathBuf, String> {
    let file_name = primary_binary_path
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| "Target executable has invalid filename".to_string())?;
    Ok(primary_binary_path.with_file_name(companion_binary_name(file_name)))
}

fn stage_replacement(target_exe: &Path, source_exe: &Path) -> Result<PlannedReplacement, String> {
    let source_meta = fs::metadata(source_exe).map_err(|e| format!("Source missing: {e}"))?;
    if source_meta.len() == 0 {
        return Err(format!(
            "Source executable is empty: {}",
            source_exe.display()
        ));
    }

    let target_dir = target_exe
        .parent()
        .ok_or_else(|| "Target executable path has no parent dir".to_string())?;
    fs::create_dir_all(target_dir)
        .map_err(|e| format!("Failed to ensure target dir exists: {e}"))?;

    let file_name = target_exe
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| "Target executable has invalid filename".to_string())?;
    let tmp_name = format!(".{file_name}.gwt-update-{}.tmp", std::process::id());
    let tmp_path = target_dir.join(tmp_name);
    let _ = fs::remove_file(&tmp_path);
    fs::copy(source_exe, &tmp_path).map_err(|e| format!("Failed to copy new executable: {e}"))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(target_exe)
            .ok()
            .map(|m| m.permissions().mode())
            .unwrap_or(0o755);
        let mut perms = fs::metadata(&tmp_path)
            .map_err(|e| format!("Failed to read tmp metadata: {e}"))?
            .permissions();
        perms.set_mode(mode | 0o111);
        let _ = fs::set_permissions(&tmp_path, perms);
    }

    let backup_path = target_dir.join(format!("{file_name}.old"));
    let had_target = target_exe.exists();
    // Without a target, the backup of an earlier attempt is the only copy.
    if had_target {
        let _ = fs::remove_file(&backup_path);
    }

    Ok(PlannedReplacement {
        target: target_exe.to_path_buf(),
        backup: backup_path,
        tmp: tmp_path,
        had_target,
    })
}

fn stage_replacement_plan(pairs: &[(&Path, &Path)]) -> Result<Vec<PlannedReplacement>, String> {
    let mut staged = Vec::with_capacity(pairs.len());
    for (target, source) in pairs {
        match stage_replacement(target, source) {
            Ok(replacement) => staged.push(replacement),
            Err(err) => {
                cleanup_staged_replacements(&staged);
                return Err(err);
            }
        }
    }
    Ok(staged)
}

fn cleanup_staged_replacements(replacements: &[PlannedReplacement]) {
    for replacement in replacements {
        let _ = fs::remove_file(&replacement.tmp);
    }
}

fn rollback_applied_replacements(replacements: &[PlannedReplacement]) {
    for replacement in replacements.iter().rev() {
        let _ = fs::remove_file(&replacement.target);
        if replacement.had_target && replacement.backup.exists() {
            let _ = fs::rename(&replacement.backup, &replacement.target);
        }
    }
}

fn apply_replacement_plan(replacements: &[PlannedReplacement]) -> Result<(), String> {
    apply_replacement_plan_with(replacements, replace_paths)
}

fn apply_replacement_plan_with<F>(
    replacements: &[PlannedReplacement],
    mut replace_one: F,
) -> Result<(), String>
where
    F: FnMut(&Path, &Path, &Path) -> io::Result<()>,
{
    for (idx, replacement) in replacements.iter().enumerate() {
        if let Err(err) = replace_one(&replacement.target, &replacement.backup, &replacement.tmp) {
            let _ = fs::remove_file(&replacement.tmp);
            cleanup_staged_replacements(&replacements[idx + 1..]);
            rollback_applied_replacements(&replacements[..idx]);
            return Err(format!("Failed to replace executable: {err}"));
        }
    }
    Ok(())
}

fn replace_paths(target_exe: &Path, backup_path: &Path, tmp_path: &Path) -> io::Result<()> {
    let had_target = target_exe.exists();
    if had_target {
        let _ = fs::remove_file(backup_path);
        fs::rename(target_exe, backup_path)?;
    }
    if let Err(err) = fs::rename(tmp_path, target_exe) {
        // Roll back: restore the original so the app is not left without an executable.
        if had_target && !target_exe.exists() && backup_path.exists() {
            let _ = fs::rename(backup_path, target_exe);
        }
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn pending_wait_log_retains_project_diagnostic_for_status() {
        let temp = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(temp.path());
        let project = temp.path().join("repo");
        std::fs::create_dir_all(&project).unwrap();
        super::log_update_event(
            "pending_waiting",
            &[
                ("project_root", project.to_str().unwrap()),
                ("version", "9.106.0"),
                ("reason", "active agents"),
                ("next_evaluation_at", "2026-10-01T12:00:15Z"),
            ],
        );
        let path = crate::paths::gwt_project_dir_for_repo_path(&project).join("update-wait.json");
        assert!(
            path.exists(),
            "status needs the latest project wait observation"
        );
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(value["reason"], "active agents");
        assert_eq!(value["next_evaluation_at"], "2026-10-01T12:00:15Z");
        assert_eq!(value["version"], "9.106.0");
        assert!(value["observed_at"].as_str().is_some());
    }
    use std::{
        io::{Cursor, Read, Write},
        net::TcpListener,
        path::Path,
        sync::Mutex,
        thread,
    };

    use super::*;

    #[cfg(target_os = "windows")]
    use std::time::Duration as StdDuration;

    #[cfg(test)]
    #[cfg(target_os = "windows")]
    static ENV_MUTEX: Mutex<()> = Mutex::new(());

    fn serve_once(path: &str, status: &str, content_type: &str, body: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let path = path.trim_start_matches('/').to_string();
        let status = status.to_string();
        let content_type = content_type.to_string();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buffer = [0u8; 2048];
            let _ = stream.read(&mut buffer);
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream
                .write_all(response.as_bytes())
                .expect("write response");
            stream.write_all(&body).expect("write body");
        });
        format!("http://{addr}/{path}")
    }

    /// Like [`serve_once`], but the base URL carries no path and the request
    /// target the manager asked for is reported back.
    fn serve_once_recording(body: Vec<u8>) -> (String, std::sync::mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buffer = [0u8; 2048];
            let read = stream.read(&mut buffer).unwrap_or(0);
            let request = String::from_utf8_lossy(&buffer[..read]);
            let target = request.split_whitespace().nth(1).unwrap_or_default();
            let _ = sender.send(target.to_string());
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream
                .write_all(response.as_bytes())
                .expect("write response");
            stream.write_all(&body).expect("write body");
        });
        (format!("http://{addr}"), receiver)
    }

    fn release_json(tag: &str, extra: &str) -> String {
        format!(
            r#"{{"tag_name":"{tag}","html_url":"https://github.com/akiojin/gwt/releases/tag/{tag}","assets":[]{extra}}}"#
        )
    }

    /// Issue #8213 AC-3 (FR-RC1 / AC-118): the RC channel offers the newest
    /// published release of the list, which `/releases/latest` never returns.
    #[test]
    fn issue_8213_rc_channel_offers_the_newest_prerelease() {
        let temp = tempfile::tempdir().unwrap();
        let list = format!(
            "[{},{},{},{}]",
            release_json("v100.0.0", r#","draft":true"#),
            release_json("v99.1.0-rc.1", r#","prerelease":true"#),
            release_json("v99.1.0-rc.2", r#","prerelease":true"#),
            release_json("v99.0.0", ""),
        );
        let (base_url, requested) = serve_once_recording(list.into_bytes());
        let mgr = UpdateManager::new()
            .with_channel(UpdateChannel::Rc)
            .with_api_base_url(base_url)
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));

        match mgr.check(true) {
            UpdateState::Available { latest, .. } => assert_eq!(latest, "99.1.0-rc.2"),
            other => panic!("expected the newest RC, got {other:?}"),
        }
        assert_eq!(
            requested.recv().unwrap(),
            "/repos/akiojin/gwt/releases?per_page=30"
        );
    }

    /// Issue #8213 (release-flow AC-017): the formal channel keeps asking for
    /// the latest release, so a prerelease is never its candidate.
    #[test]
    fn issue_8213_stable_channel_asks_only_for_the_latest_release() {
        let temp = tempfile::tempdir().unwrap();
        let (base_url, requested) = serve_once_recording(release_json("v99.0.0", "").into_bytes());
        let mgr = UpdateManager::new()
            .with_channel(UpdateChannel::Stable)
            .with_api_base_url(base_url)
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));

        match mgr.check(true) {
            UpdateState::Available { latest, .. } => assert_eq!(latest, "99.0.0"),
            other => panic!("expected the formal release, got {other:?}"),
        }
        assert_eq!(
            requested.recv().unwrap(),
            "/repos/akiojin/gwt/releases/latest"
        );
    }

    /// FR-RC4: a prerelease remembered by the RC channel is not a candidate once
    /// the formal channel is chosen, even while the cached check is still fresh.
    #[test]
    fn stable_channel_does_not_offer_a_prerelease_cached_by_the_rc_channel() {
        let temp = tempfile::tempdir().unwrap();
        let (base_url, requested) = serve_once_recording(release_json("v0.0.1", "").into_bytes());
        let mgr = UpdateManager::new()
            .with_channel(UpdateChannel::Stable)
            .with_api_base_url(base_url)
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));
        write_cache(
            mgr.cache_path(),
            &UpdateCacheFile {
                checked_at: UtcTimestamp::now(),
                latest_version: Some("99.0.0-rc.1".to_string()),
                release_url: None,
                portable_asset_url: None,
                installer_asset_url: None,
                asset_url: None,
            },
        )
        .unwrap();

        let state = mgr.check(false);
        assert!(matches!(state, UpdateState::UpToDate { .. }), "{state:?}");
        assert_eq!(
            requested.recv().unwrap(),
            "/repos/akiojin/gwt/releases/latest"
        );
    }

    /// FR-RC4: settings that cannot be read may name the formal channel, so an
    /// RC build must not move to another RC on its own.
    #[test]
    fn unreadable_settings_keep_updates_on_formal_releases() {
        let temp = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(temp.path());
        let rc = Version::parse("9.187.0-rc.3").unwrap();
        let path = crate::paths::gwt_config_path();
        let channel = || UpdateChannel::resolve(configured_update_channel().as_deref(), &rc);
        assert_eq!(channel(), UpdateChannel::Rc, "no settings file");

        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "update_channel = \"rc\"\n").unwrap();
        assert_eq!(channel(), UpdateChannel::Rc);
        fs::write(&path, "update_channel = \"stable\"\nbroken = [\n").unwrap();
        assert_eq!(channel(), UpdateChannel::Stable);
    }

    /// Issue #8213 AC-5 (FR-RC3): only the executable a payload was staged
    /// for may apply it at startup.
    #[test]
    fn issue_8213_pending_payload_names_the_executable_it_was_staged_for() {
        let temp = tempfile::tempdir().unwrap();
        let installed = temp.path().join("installed-gwt");
        let checkout = temp.path().join("checkout-gwt");
        fs::write(&installed, "installed").unwrap();
        fs::write(&checkout, "checkout").unwrap();
        let mut manifest = PendingUpdateManifest {
            version: "9.187.0".to_string(),
            asset_url: "https://example.invalid/update".to_string(),
            payload: PreparedPayload::PortableBinary {
                path: temp.path().join("payload"),
            },
            downloaded_at: "2026-12-10T00:00:00Z".to_string(),
            origin: PendingUpdateOrigin::ManualLater,
            auto_apply_deferred: false,
            target_exe: Some(installed.clone()),
        };
        assert_eq!(
            manifest.target_for(&installed),
            PendingUpdateTarget::ThisExecutable
        );
        assert_eq!(
            manifest.target_for(&checkout),
            PendingUpdateTarget::AnotherExecutable
        );

        // A manifest written before targets were recorded keeps loading.
        manifest.target_exe = None;
        let legacy = serde_json::to_string(&manifest).unwrap();
        assert!(!legacy.contains("target_exe"));
        let legacy: PendingUpdateManifest = serde_json::from_str(&legacy).unwrap();
        assert_eq!(
            legacy.target_for(&installed),
            PendingUpdateTarget::Unrecorded
        );
    }

    #[test]
    fn issue_8213_update_channel_follows_the_setting_then_the_running_build() {
        let formal = Version::parse("9.187.0").unwrap();
        let rc = Version::parse("9.187.0-rc.3").unwrap();
        assert_eq!(UpdateChannel::resolve(None, &formal), UpdateChannel::Stable);
        assert_eq!(UpdateChannel::resolve(None, &rc), UpdateChannel::Rc);
        assert_eq!(
            UpdateChannel::resolve(Some("rc"), &formal),
            UpdateChannel::Rc
        );
        assert_eq!(
            UpdateChannel::resolve(Some("stable"), &rc),
            UpdateChannel::Stable
        );
        assert_eq!(
            UpdateChannel::resolve(Some("nightly"), &formal),
            UpdateChannel::Stable
        );
    }

    fn zip_body(file_name: &str, contents: &[u8]) -> Vec<u8> {
        let cursor = Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(cursor);
        writer
            .start_file(file_name, zip::write::FileOptions::<()>::default())
            .expect("start zip file");
        writer.write_all(contents).expect("write zip body");
        let daemon_name = companion_binary_name(file_name);
        writer
            .start_file(daemon_name, zip::write::FileOptions::<()>::default())
            .expect("start daemon zip file");
        writer
            .write_all(b"zip-daemon")
            .expect("write daemon zip body");
        writer.finish().expect("finish zip").into_inner()
    }

    fn tar_gz_bundle_body(primary: &[u8], daemon: &[u8]) -> Vec<u8> {
        let cursor = Cursor::new(Vec::new());
        let encoder = flate2::write::GzEncoder::new(cursor, flate2::Compression::default());
        let mut archive = tar::Builder::new(encoder);

        let mut header = tar::Header::new_gnu();
        header.set_size(primary.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        archive
            .append_data(&mut header, "dist/gwt-linux-x86_64/gwt", primary)
            .expect("append gwt");

        let mut daemon_header = tar::Header::new_gnu();
        daemon_header.set_size(daemon.len() as u64);
        daemon_header.set_mode(0o755);
        daemon_header.set_cksum();
        archive
            .append_data(&mut daemon_header, "dist/gwt-linux-x86_64/gwtd", daemon)
            .expect("append gwtd");

        archive
            .into_inner()
            .expect("finish tar")
            .finish()
            .expect("finish gzip")
            .into_inner()
    }

    #[test]
    fn parse_tag_version_accepts_v_prefix() {
        assert_eq!(parse_tag_version("v1.2.3"), Some(Version::new(1, 2, 3)));
        assert_eq!(parse_tag_version("1.2.3"), Some(Version::new(1, 2, 3)));
    }

    #[test]
    fn asset_name_from_url_extracts_filename() {
        assert_eq!(
            asset_name_from_url("https://example.com/a/b/c.exe"),
            Some("c.exe".to_string())
        );
    }

    #[test]
    fn check_uses_fresh_cache_without_network() {
        let temp = tempfile::tempdir().unwrap();
        let mgr = UpdateManager::new()
            .with_api_base_url("http://127.0.0.1:9")
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));

        let cache = UpdateCacheFile {
            checked_at: UtcTimestamp::now(),
            latest_version: Some("999.0.0".to_string()),
            release_url: Some("https://example.com/release".to_string()),
            portable_asset_url: None,
            installer_asset_url: None,
            asset_url: Some("https://example.com/asset".to_string()),
        };
        write_cache(mgr.cache_path(), &cache).unwrap();

        let state = mgr.check(false);
        match state {
            UpdateState::Available { latest, .. } => assert_eq!(latest, "999.0.0"),
            _ => panic!("expected Available from cache, got {state:?}"),
        }
    }

    #[test]
    fn every_settled_update_stays_in_the_history() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let result = |outcome, to: &str, at: &str, message: Option<&str>| UpdateApplyResult {
            outcome,
            from_version: "9.61.0".into(),
            to_version: to.into(),
            observed_version: to.into(),
            attempt: 1,
            recorded_at: at.into(),
            message: message.map(str::to_string),
            notify_on_gui_startup: true,
            target_exe: None,
        };
        // An earlier version of gwt left only the last result.
        let before = result(
            UpdateApplyOutcome::Success,
            "9.61.0",
            "2026-12-01T00:00:00Z",
            None,
        );
        write_json_atomically(dir, "apply-result.json", &before, "fixture").unwrap();
        let failure = |at| {
            result(
                UpdateApplyOutcome::Failure,
                "9.62.0",
                at,
                Some("The connection was lost."),
            )
        };
        persist_update_apply_result_in(dir, &failure("2026-12-02T00:00:00Z")).unwrap();
        persist_update_apply_result_in(dir, &failure("2026-12-02T00:05:00Z")).unwrap();
        let success = result(
            UpdateApplyOutcome::Success,
            "9.62.0",
            "2026-12-03T00:00:00Z",
            None,
        );
        persist_update_apply_result_in(dir, &success).unwrap();
        // The notice of the same settle was shown: not another update.
        let shown = UpdateApplyResult {
            notify_on_gui_startup: false,
            ..success.clone()
        };
        persist_update_apply_result_in(dir, &shown).unwrap();
        let history = load_update_history_in(dir).unwrap();
        assert_eq!(
            history
                .iter()
                .map(|entry| (
                    entry.to_version.as_str(),
                    entry.recorded_at.as_str(),
                    entry.attempt
                ))
                .collect::<Vec<_>>(),
            [
                ("9.61.0", "2026-12-01T00:00:00Z", 1),
                ("9.62.0", "2026-12-02T00:05:00Z", 2),
                ("9.62.0", "2026-12-03T00:00:00Z", 1),
            ]
        );

        fs::write(dir.join(UPDATE_HISTORY_FILE), "{").unwrap();
        persist_update_apply_result_in(dir, &before).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join(UPDATE_HISTORY_FILE)).unwrap(),
            "{",
            "a history that cannot be read keeps its bytes"
        );
        assert_eq!(load_update_apply_result_in(dir), Some(before));
    }

    fn fake_app_bundle(root: &Path, version: &str) -> PathBuf {
        let contents = root.join("GWT.app").join("Contents");
        fs::create_dir_all(contents.join("MacOS")).unwrap();
        fs::write(
            contents.join("Info.plist"),
            format!(
                "<?xml version=\"1.0\"?>\n<plist version=\"1.0\">\n<dict>\n  \
                 <key>CFBundleShortVersionString</key>\n  <string>{version}</string>\n\
                 </dict>\n</plist>\n"
            ),
        )
        .unwrap();
        contents.join("MacOS").join("gwt")
    }

    #[test]
    fn issue_3807_installed_bundle_version_reads_info_plist() {
        let temp = tempfile::tempdir().unwrap();
        let exe = fake_app_bundle(temp.path(), "9.200.1");
        assert_eq!(
            installed_bundle_version(&exe),
            Some(Version::new(9, 200, 1))
        );
        assert_eq!(installed_bundle_version(&temp.path().join("gwt")), None);
    }

    #[test]
    fn issue_3807_effective_version_prefers_a_newer_installed_bundle() {
        let temp = tempfile::tempdir().unwrap();
        let exe = fake_app_bundle(temp.path(), "9.2.0");
        assert_eq!(effective_current_version_for("9.1.0", Some(&exe)), "9.2.0");
        assert_eq!(effective_current_version_for("9.3.0", Some(&exe)), "9.3.0");
        assert_eq!(effective_current_version_for("9.1.0", None), "9.1.0");
    }

    #[test]
    fn issue_3807_installed_newer_bundle_suppresses_the_update_cta() {
        let temp = tempfile::tempdir().unwrap();
        let exe = fake_app_bundle(temp.path(), "999.0.0");
        let mgr = UpdateManager::new()
            .with_api_base_url("http://127.0.0.1:9")
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"))
            .with_current_exe(&exe);
        let cache = UpdateCacheFile {
            checked_at: UtcTimestamp::now(),
            latest_version: Some("999.0.0".to_string()),
            release_url: Some("https://example.com/release".to_string()),
            portable_asset_url: None,
            installer_asset_url: None,
            asset_url: Some("https://example.com/asset".to_string()),
        };
        write_cache(mgr.cache_path(), &cache).unwrap();

        let state = mgr.check(false);
        assert!(
            matches!(state, UpdateState::UpToDate { .. }),
            "an already-installed release must not be offered again: {state:?}"
        );
    }

    #[test]
    fn force_check_bypasses_cache_and_can_fail() {
        let temp = tempfile::tempdir().unwrap();
        let mgr = UpdateManager::new()
            .with_api_base_url("http://127.0.0.1:9")
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));

        let cache = UpdateCacheFile {
            checked_at: UtcTimestamp::now(),
            latest_version: Some("999.0.0".to_string()),
            release_url: Some("https://example.com/release".to_string()),
            portable_asset_url: None,
            installer_asset_url: None,
            asset_url: Some("https://example.com/asset".to_string()),
        };
        write_cache(mgr.cache_path(), &cache).unwrap();

        let state = mgr.check(true);
        assert!(matches!(state, UpdateState::Failed { .. }));
    }

    #[test]
    fn manual_check_bypasses_fresh_cache_and_offers_failed_newer_release() {
        let home = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(home.path());
        let base = serve_once(
            "",
            "200 OK",
            "application/json",
            br#"{"tag_name":"v99.0.0","html_url":"https://example.com/release","assets":[]}"#
                .to_vec(),
        );
        let mgr = UpdateManager::new().with_api_base_url(base);
        write_cache(
            mgr.cache_path(),
            &UpdateCacheFile {
                checked_at: UtcTimestamp::now(),
                latest_version: Some("999.0.0".to_string()),
                release_url: Some("https://example.com/cached".to_string()),
                portable_asset_url: None,
                installer_asset_url: None,
                asset_url: None,
            },
        )
        .unwrap();
        persist_update_apply_result(&UpdateApplyResult {
            outcome: UpdateApplyOutcome::Failure,
            from_version: mgr.current_version.to_string(),
            to_version: "99.0.0".to_string(),
            observed_version: mgr.current_version.to_string(),
            attempt: 1,
            recorded_at: UtcTimestamp::now().to_rfc3339(),
            message: Some("version mismatch".to_string()),
            notify_on_gui_startup: false,
            target_exe: None,
        })
        .unwrap();

        let version = Version::parse("99.0.0").unwrap();
        assert!(!mgr.is_normal_update_candidate(&version));
        let result = load_update_apply_result().unwrap();
        // What failed for another gwt of this computer says nothing here.
        persist_update_apply_result(&UpdateApplyResult {
            target_exe: Some(home.path().join("elsewhere").join("gwt")),
            ..result.clone()
        })
        .unwrap();
        assert!(mgr.is_normal_update_candidate(&version));
        persist_update_apply_result(&result).unwrap();

        let state = mgr.check_manual_for_executable(None);
        assert!(matches!(state, UpdateState::Available { latest, .. } if latest == "99.0.0"));
        // The one-shot server is now closed. A later explicit check must
        // surface its failure rather than reusing the finished flight/cache.
        assert!(matches!(
            mgr.check_manual_for_executable(None),
            UpdateState::Failed { .. }
        ));
        let log = fs::read_to_string(update_log_path()).unwrap();
        assert!(
            log.lines().any(|line| {
                let entry: serde_json::Value = serde_json::from_str(line).unwrap();
                entry["stage"] == "check_started" && entry["source"] == "manual"
            }),
            "{log}"
        );
    }

    #[test]
    fn manual_check_never_offers_current_or_older_release() {
        let temp = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(temp.path());
        for latest in [env!("CARGO_PKG_VERSION"), "0.0.0"] {
            let base = serve_once(
                "",
                "200 OK",
                "application/json",
                format!(r#"{{"tag_name":"v{latest}","html_url":"https://example.com/release","assets":[]}}"#)
                    .into_bytes(),
            );
            let mgr = UpdateManager::new()
                .with_api_base_url(base)
                .with_cache_path(temp.path().join("update-check.json"));
            assert!(matches!(
                mgr.check_manual_for_executable(None),
                UpdateState::UpToDate { .. }
            ));
        }
    }

    #[test]
    fn manual_and_periodic_checks_share_an_in_flight_release_lookup() {
        let home = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(home.path());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let key = format!("{base}/repos/akiojin/gwt/releases/latest");
        let (arrived_tx, arrived_rx) = std::sync::mpsc::channel();
        let (respond_tx, respond_rx) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 2048];
            assert!(stream.read(&mut buffer).unwrap() > 0);
            arrived_tx.send(()).unwrap();
            respond_rx.recv().unwrap();
            let body =
                r#"{"tag_name":"v99.0.0","html_url":"https://example.com/release","assets":[]}"#;
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        });
        let manager = UpdateManager::new().with_api_base_url(base);
        persist_update_apply_result(&UpdateApplyResult {
            outcome: UpdateApplyOutcome::Failure,
            from_version: manager.current_version.to_string(),
            to_version: "99.0.0".to_string(),
            observed_version: manager.current_version.to_string(),
            attempt: 1,
            recorded_at: UtcTimestamp::now().to_rfc3339(),
            message: Some("version mismatch".to_string()),
            notify_on_gui_startup: false,
            target_exe: None,
        })
        .unwrap();
        let periodic = manager.clone();
        let periodic = thread::spawn(move || periodic.check_for_executable(true, None));
        arrived_rx.recv().unwrap();
        let manual = thread::spawn(move || manager.check_manual_for_executable(None));
        // Hold the HTTP response until both callers joined this exact flight;
        // observing ownership avoids a scheduler-dependent sleep/barrier race.
        loop {
            let joined = LATEST_RELEASE_FLIGHTS
                .get()
                .unwrap()
                .lock()
                .unwrap()
                .get(&key)
                .is_some_and(|flight| std::sync::Arc::strong_count(flight) >= 3);
            if joined {
                break;
            }
            assert!(
                !periodic.is_finished() && !manual.is_finished(),
                "a check completed without joining the active lookup"
            );
            thread::yield_now();
        }
        respond_tx.send(()).unwrap();
        let periodic = periodic.join().unwrap();
        let manual = manual.join().unwrap();
        server.join().unwrap();
        assert!(matches!(&manual, UpdateState::Available { latest, .. } if latest == "99.0.0"));
        assert!(matches!(periodic, UpdateState::UpToDate { .. }));
        assert!(!LATEST_RELEASE_FLIGHTS
            .get()
            .unwrap()
            .lock()
            .unwrap()
            .contains_key(&key));
    }

    #[test]
    fn issue_6001_release_failure_preserves_reset_and_logs_cause() {
        let home = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(home.path());
        let reset = "2099-01-01T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        let base = serve_once(
            "",
            "403 Forbidden",
            &format!(
                "application/json\r\nx-ratelimit-remaining: 0\r\nx-ratelimit-reset: {}",
                reset.timestamp()
            ),
            br#"{"message":"API rate limit exceeded"}"#.to_vec(),
        );
        let state = UpdateManager::new().with_api_base_url(base).check(true);
        let value = serde_json::to_value(&state).unwrap();
        assert_eq!(value["retry_at"], reset.to_rfc3339_seconds());
        let log = fs::read_to_string(update_log_path()).unwrap();
        assert!(log.contains("primary_rate_limit"), "{log}");

        let base = serve_once(
            "",
            "403 Forbidden",
            "application/json",
            br#"{"message":"Resource not accessible"}"#.to_vec(),
        );
        let state = UpdateManager::new().with_api_base_url(base).check(true);
        let value = serde_json::to_value(&state).unwrap();
        assert!(value.get("retry_at").is_none());
        assert!(fs::read_to_string(update_log_path())
            .unwrap()
            .contains("forbidden"));
    }

    #[test]
    fn issue_6001_auth_selection_is_lazy_and_release_only() {
        let token = release_token_with(
            |key| {
                Some(
                    if key == "GH_TOKEN" {
                        "gh-env"
                    } else {
                        "github-env"
                    }
                    .into(),
                )
            },
            || panic!("env credentials must avoid a gh spawn"),
        )
        .unwrap();
        assert_eq!(token, "Bearer gh-env");
        assert!(token.is_sensitive());
        let fallback = release_token_with(
            |key| (key == "GITHUB_TOKEN").then(|| "github-env".into()),
            || panic!("GITHUB_TOKEN must avoid a gh spawn"),
        )
        .unwrap();
        assert_eq!(fallback, "Bearer github-env");
        let gh = release_token_with(|_| Some("  ".into()), || Some("gh-store\n".into())).unwrap();
        assert_eq!(gh, "Bearer gh-store");
        assert!(release_token_with(|_| None, || None).is_none());
        assert!(release_token_with(|_| None, || Some("\n".into())).is_none());

        let mgr = UpdateManager::new();
        let url = "https://api.github.com/repos/akiojin/gwt/releases/latest";
        let request = mgr
            .release_request(url, || Some(token.clone()))
            .build()
            .unwrap();
        assert_eq!(request.headers()[AUTHORIZATION], token);
        for url in [
            "http://127.0.0.1/releases/latest",
            "https://example.com/releases/latest",
            "http://api.github.com/releases/latest",
        ] {
            let request = mgr
                .release_request(url, || {
                    panic!("custom origins must not resolve credentials")
                })
                .build()
                .unwrap();
            assert!(!request.headers().contains_key(AUTHORIZATION));
        }
        assert!(!mgr
            .client
            .get(url)
            .build()
            .unwrap()
            .headers()
            .contains_key(AUTHORIZATION));
        assert!(!format!("{request:?} {mgr:?}").contains("gh-env"));
    }

    #[test]
    fn issue_6001_secondary_limit_uses_retry_after_without_waiting_for_core_reset() {
        let now = "2026-10-22T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", HeaderValue::from_static("120"));
        headers.insert("x-ratelimit-remaining", HeaderValue::from_static("100"));
        headers.insert(
            "x-ratelimit-reset",
            HeaderValue::from_str(&(now.timestamp() + 3600).to_string()).unwrap(),
        );
        assert_eq!(
            release_http_failure(reqwest::StatusCode::TOO_MANY_REQUESTS, &headers, "", now),
            (
                "secondary_rate_limit",
                Some(now + time::Duration::seconds(120))
            )
        );
        headers.insert(
            "retry-after",
            HeaderValue::from_static("Thu, 22 Oct 2026 00:02:00 GMT"),
        );
        assert_eq!(
            release_http_failure(reqwest::StatusCode::TOO_MANY_REQUESTS, &headers, "", now),
            (
                "secondary_rate_limit",
                Some(now + time::Duration::seconds(120))
            )
        );
        headers.remove("retry-after");
        assert_eq!(
            release_http_failure(
                reqwest::StatusCode::FORBIDDEN,
                &headers,
                "You have exceeded a secondary rate limit",
                now
            ),
            (
                "secondary_rate_limit",
                Some(now + time::Duration::seconds(60))
            )
        );
    }

    #[test]
    fn issue_6001_release_requests_do_not_follow_redirects() {
        let home = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(home.path());
        let base = serve_once(
            "",
            "302 Found",
            "application/json\r\nLocation: http://127.0.0.1:9/secret",
            Vec::new(),
        );
        let state = UpdateManager::new().with_api_base_url(base).check(true);
        assert!(matches!(state, UpdateState::Failed { message, .. } if message.contains("302")));
    }

    #[test]
    fn check_fetches_release_and_caches_available_or_invalid_tags() {
        let temp = tempfile::tempdir().unwrap();
        let platform = Platform::detect();
        let portable_name = platform
            .portable_asset_name()
            .unwrap_or_else(|| "gwt-linux-x86_64.tar.gz".to_string());
        let portable_url = "https://example.com/downloads/portable";
        let release_body = format!(
            r#"{{
  "tag_name": "v99.0.0",
  "html_url": "https://github.com/akiojin/gwt/releases/tag/v99.0.0",
  "assets": [
    {{
      "name": "{portable_name}",
      "browser_download_url": "{portable_url}"
    }}
  ]
}}"#
        );
        let base_url = serve_once(
            "/repos/akiojin/gwt/releases/latest",
            "200 OK",
            "application/json",
            release_body.into_bytes(),
        );
        let mgr = UpdateManager::new()
            .with_api_base_url(base_url)
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));

        let state = mgr.check(true);
        match state {
            UpdateState::Available {
                latest,
                release_url,
                asset_url,
                ..
            } => {
                assert_eq!(latest, "99.0.0");
                assert_eq!(
                    release_url,
                    "https://github.com/akiojin/gwt/releases/tag/v99.0.0"
                );
                assert_eq!(asset_url.as_deref(), Some(portable_url));
            }
            other => panic!("expected available update, got {other:?}"),
        }

        let cached = read_cache(mgr.cache_path()).expect("cache");
        assert_eq!(cached.latest_version.as_deref(), Some("99.0.0"));
        assert_eq!(cached.asset_url.as_deref(), Some(portable_url));

        let bad_base_url = serve_once(
            "/repos/akiojin/gwt/releases/latest",
            "200 OK",
            "application/json",
            br#"{"tag_name":"not-a-semver","html_url":"https://example.com/release","assets":[]}"#
                .to_vec(),
        );
        let bad_mgr = UpdateManager::new()
            .with_api_base_url(bad_base_url)
            .with_cache_path(temp.path().join("bad-update-check.json"))
            .with_updates_dir(temp.path().join("bad-updates"));
        let failed = bad_mgr.check(true);
        assert!(matches!(
            failed,
            UpdateState::Failed { ref message, .. }
                if message.contains("Failed to parse release tag as version")
        ));
    }

    #[test]
    fn prepare_update_rejects_checksum_mismatch_before_staging() {
        let temp = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(temp.path());
        let asset_url = serve_once(
            "/gwt.pkg",
            "200 OK",
            "application/octet-stream",
            b"changed payload".to_vec(),
        );
        let mgr = UpdateManager::new()
            .with_api_base_url(serve_payload_metadata(&asset_url, b"published payload"))
            .with_updates_dir(temp.path().to_path_buf());

        let err = mgr.prepare_update("99.0.0", &asset_url).unwrap_err();
        assert!(
            err.contains("SHA-256 checksum mismatch for gwt.pkg"),
            "{err}"
        );
        assert!(!temp.path().join("v99.0.0").join("gwt.pkg").exists());
        let log = fs::read_to_string(update_log_path()).unwrap();
        assert!(log.lines().any(|line| {
            let entry: serde_json::Value = serde_json::from_str(line).unwrap();
            entry["stage"] == "payload_integrity_failed" && entry["reason"] == err.as_str()
        }));
    }

    fn serve_payload_metadata(asset_url: &str, bytes: &[u8]) -> String {
        let release = serde_json::json!({
            "tag_name": "v99.0.0",
            "html_url": "https://example.invalid/release",
            "assets": [{
                "name": asset_url.rsplit('/').next().unwrap(),
                "browser_download_url": asset_url,
                "digest": format!("sha256:{:x}", Sha256::digest(bytes)),
            }]
        });
        serve_once(
            "/",
            "200 OK",
            "application/json",
            serde_json::to_vec(&release).unwrap(),
        )
        .trim_end_matches('/')
        .to_owned()
    }

    fn serve_update_payload(
        mgr: &mut UpdateManager,
        path: &str,
        status: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> String {
        let url = serve_once(path, status, content_type, body.clone());
        mgr.api_base_url = serve_payload_metadata(&url, &body);
        url
    }

    #[test]
    fn prepare_update_handles_direct_binary_archives_installers_and_errors() {
        let temp = tempfile::tempdir().unwrap();
        let mut mgr = UpdateManager::new()
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));

        let direct_url = serve_update_payload(
            &mut mgr,
            "/gwt.bin",
            "200 OK",
            "application/octet-stream",
            b"bin".to_vec(),
        );
        let direct = mgr
            .prepare_update("99.0.0", &direct_url)
            .expect("direct binary");
        match direct {
            PreparedPayload::PortableBinary { path } => {
                assert_eq!(fs::read(path).unwrap(), b"bin");
            }
            other => panic!("expected direct binary payload, got {other:?}"),
        }

        let binary_name = Platform::detect().binary_name();
        let archive_url = serve_update_payload(
            &mut mgr,
            "/gwt.zip",
            "200 OK",
            "application/zip",
            zip_body(&binary_name, b"zip-bin"),
        );
        let archive = mgr.prepare_update("99.0.1", &archive_url).expect("archive");
        match archive {
            PreparedPayload::PortableBinary { path } => {
                assert_eq!(
                    path.file_name().and_then(|name| name.to_str()),
                    Some(binary_name.as_str())
                );
                assert_eq!(fs::read(path).unwrap(), b"zip-bin");
            }
            other => panic!("expected extracted archive payload, got {other:?}"),
        }

        let installer_url = serve_update_payload(
            &mut mgr,
            "/gwt.pkg",
            "200 OK",
            "application/octet-stream",
            b"pkg".to_vec(),
        );
        let installer = mgr
            .prepare_update("99.0.2", &installer_url)
            .expect("installer");
        assert_eq!(
            installer,
            PreparedPayload::Installer {
                path: temp.path().join("updates").join("v99.0.2").join("gwt.pkg"),
                kind: InstallerKind::MacPkg,
            }
        );

        let empty_url = serve_update_payload(
            &mut mgr,
            "/empty.bin",
            "200 OK",
            "application/octet-stream",
            Vec::new(),
        );
        let empty_err = mgr.prepare_update("99.0.3", &empty_url).unwrap_err();
        assert!(empty_err.contains("Downloaded payload is empty"));

        let status_err_url = serve_update_payload(
            &mut mgr,
            "/missing.bin",
            "404 Not Found",
            "text/plain",
            b"missing".to_vec(),
        );
        let status_err = mgr.prepare_update("99.0.4", &status_err_url).unwrap_err();
        assert!(status_err.contains("Download failed with status 404"));
    }

    #[test]
    fn restart_args_and_helper_process_helpers_round_trip() {
        let temp = tempfile::tempdir().unwrap();
        let mgr = UpdateManager::new()
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));

        let args_path = temp.path().join("restart").join("args.json");
        mgr.write_restart_args_file(&args_path, vec!["--version".to_string()])
            .expect("write restart args");
        assert_eq!(
            UpdateManager::read_restart_args_file(&args_path).expect("read restart args"),
            vec!["--version".to_string()]
        );

        let current_exe = temp.path().join("gwt-current.exe");
        fs::write(&current_exe, b"binary").unwrap();
        let helper_copy = mgr
            .make_helper_copy(&current_exe, "99.1.0")
            .expect("helper copy");
        assert_eq!(fs::read(&helper_copy).unwrap(), b"binary");

        mgr.spawn_internal_apply_update(
            Path::new("git"),
            999_999,
            Path::new("target.exe"),
            Path::new("source.exe"),
            &args_path,
        )
        .expect("spawn apply helper");
        mgr.spawn_internal_run_installer(
            Path::new("git"),
            999_999,
            Path::new("target.exe"),
            Path::new("installer.pkg"),
            InstallerKind::MacPkg,
            &args_path,
        )
        .expect("spawn installer helper");
    }

    // ── SPEC-3014 FR-002: update flows through the ProcessExecutor seam ──

    use crate::process_executor::{ExecutionMode, MockProcessExecutor, ProcessOutput};

    /// Serializes the dmg-installer tests: the mount point is derived from
    /// the process id, so parallel tests would otherwise share (and race on)
    /// the same directory.
    static DMG_MOUNT_MUTEX: Mutex<()> = Mutex::new(());

    struct DmgFixtureExecutor {
        mock: MockProcessExecutor,
        #[cfg(unix)]
        lock_bundle_on_attach: Option<PathBuf>,
    }

    impl ProcessExecutor for DmgFixtureExecutor {
        fn run(&self, request: ProcessRequest) -> Result<ProcessOutput, String> {
            if request.program_name() == "hdiutil"
                && request.args.first().is_some_and(|arg| arg == "attach")
            {
                let mount = Path::new(request.args.last().unwrap());
                fs::create_dir_all(mount.join("GWT.app/Contents/MacOS")).unwrap();
                fs::write(mount.join("GWT.app/Contents/MacOS/gwt"), b"new-gwt").unwrap();
                #[cfg(unix)]
                if let Some(bundle) = &self.lock_bundle_on_attach {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(bundle, fs::Permissions::from_mode(0o555)).unwrap();
                }
            }
            self.mock.run(request)
        }
    }

    #[test]
    fn spawn_internal_apply_update_records_helper_invocation() {
        let temp = tempfile::tempdir().unwrap();
        let mgr = UpdateManager::new()
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));
        let mock = MockProcessExecutor::new();
        mock.set_default_response(ProcessOutput::spawned());

        mgr.spawn_internal_apply_update_with_executor(
            Path::new("/tmp/helper"),
            4242,
            Path::new("/tmp/target"),
            Path::new("/tmp/source"),
            Path::new("/tmp/args.json"),
            &mock,
        )
        .expect("spawn apply helper");

        let requests = mock.requests();
        assert_eq!(requests.len(), 1);
        let request = &requests[0];
        assert_eq!(request.program, Path::new("/tmp/helper").as_os_str());
        assert_eq!(request.mode, ExecutionMode::Spawn);
        assert_eq!(
            request.args_lossy(),
            vec![
                "__internal",
                "apply-update",
                "--old-pid",
                "4242",
                "--target",
                "/tmp/target",
                "--source",
                "/tmp/source",
                "--args-file",
                "/tmp/args.json",
            ]
        );
    }

    #[test]
    fn spawn_internal_apply_update_propagates_spawn_failure() {
        let temp = tempfile::tempdir().unwrap();
        let mgr = UpdateManager::new()
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));
        let mock = MockProcessExecutor::new();
        mock.push_error("boom");

        let err = mgr
            .spawn_internal_apply_update_with_executor(
                Path::new("/tmp/helper"),
                1,
                Path::new("/tmp/target"),
                Path::new("/tmp/source"),
                Path::new("/tmp/args.json"),
                &mock,
            )
            .unwrap_err();
        assert_eq!(err, "Failed to spawn update helper: boom");
    }

    #[test]
    fn spawn_internal_run_installer_records_installer_kind() {
        let temp = tempfile::tempdir().unwrap();
        let mgr = UpdateManager::new()
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));
        let mock = MockProcessExecutor::new();
        mock.set_default_response(ProcessOutput::spawned());

        mgr.spawn_internal_run_installer_with_executor(
            Path::new("/tmp/helper"),
            7,
            Path::new("/tmp/target"),
            Path::new("/tmp/gwt.dmg"),
            InstallerKind::MacDmg,
            Path::new("/tmp/args.json"),
            &mock,
        )
        .expect("spawn installer helper");

        let requests = mock.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].mode, ExecutionMode::Spawn);
        assert_eq!(
            requests[0].args_lossy(),
            vec![
                "__internal",
                "run-installer",
                "--old-pid",
                "7",
                "--target",
                "/tmp/target",
                "--installer",
                "/tmp/gwt.dmg",
                "--installer-kind",
                "mac_dmg",
                "--args-file",
                "/tmp/args.json",
            ]
        );
    }

    #[test]
    fn process_probe_request_windows_uses_hidden_powershell() {
        let request = process_probe_request(123, true);
        assert_eq!(request.program_name(), "powershell");
        assert!(request.hide_window);
        assert_eq!(request.mode, ExecutionMode::Status);
        let args = request.args_lossy();
        assert_eq!(args[0], "-NoProfile");
        assert_eq!(args[1], "-Command");
        assert!(args[2].contains("Get-Process -Id 123"), "got: {}", args[2]);
    }

    #[test]
    fn process_probe_request_unix_uses_kill_zero_capture() {
        let request = process_probe_request(123, false);
        assert_eq!(request.program_name(), "kill");
        assert!(!request.hide_window);
        assert_eq!(request.mode, ExecutionMode::Capture);
        assert_eq!(request.args_lossy(), vec!["-0", "123"]);
    }

    #[test]
    fn is_process_running_maps_probe_exit_status() {
        let running = MockProcessExecutor::new();
        running.set_default_response(ProcessOutput::succeeded());
        assert!(is_process_running(4242, &running));

        let gone = MockProcessExecutor::new();
        gone.set_default_response(ProcessOutput::failed(1));
        assert!(!is_process_running(4242, &gone));
    }

    #[test]
    fn wait_for_pid_exit_returns_once_process_exits() {
        let mock = MockProcessExecutor::new();
        mock.set_default_response(ProcessOutput::failed(1));

        wait_for_pid_exit(4242, Duration::from_secs(1), &mock).expect("pid already exited");
        assert_eq!(mock.request_count(), 1);
    }

    #[test]
    fn wait_for_pid_exit_times_out_while_process_runs() {
        let mock = MockProcessExecutor::new();
        mock.set_default_response(ProcessOutput::succeeded());

        let err = wait_for_pid_exit(4242, Duration::ZERO, &mock).unwrap_err();
        assert!(
            err.contains("Timed out waiting for process 4242"),
            "got: {err}"
        );
    }

    /// Stands in for the administrator's window and keeps the commands.
    #[derive(Default)]
    struct Administrator {
        asked: std::cell::RefCell<Vec<String>>,
    }

    impl Administrator {
        fn allow(&self, shell_cmd: &str) -> Result<(), String> {
            self.asked.borrow_mut().push(shell_cmd.to_string());
            Ok(())
        }

        fn times_asked(&self) -> usize {
            self.asked.borrow().len()
        }
    }

    #[test]
    fn the_administrators_window_says_what_it_is_for() {
        let script = admin_applescript("echo \"hi\"");
        assert!(
            script.starts_with("do shell script \"echo \\\"hi\\\"\" with prompt \"gwt needs"),
            "got: {script}"
        );
        assert!(
            script.ends_with("\" with administrator privileges"),
            "got: {script}"
        );
    }

    #[test]
    fn a_refused_or_failed_administrator_command_says_so() {
        assert!(
            admin_failure(Some(-128), Some("User canceled.")).contains("permission was not given")
        );
        assert_eq!(
            admin_failure(Some(1), Some("ditto: no space left")),
            "The install command failed (1): ditto: no space left"
        );
        assert!(admin_failure(None, None).contains("gave no reason"));
    }

    #[test]
    fn run_macos_pkg_installer_invokes_macos_installer_with_quoted_path() {
        let administrator = Administrator::default();

        run_macos_pkg_installer_with_privileges(Path::new("/tmp/My Update.pkg"), &|command| {
            administrator.allow(command)
        })
        .expect("pkg install");

        assert_eq!(
            *administrator.asked.borrow(),
            ["/usr/sbin/installer -pkg '/tmp/My Update.pkg' -target /"]
        );
    }

    #[test]
    fn run_macos_dmg_installer_reports_attach_failure_without_detach() {
        let _guard = DMG_MOUNT_MUTEX
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let installer = temp.path().join("gwt.dmg");
        fs::write(&installer, b"dmg").unwrap();
        let mock = MockProcessExecutor::new();
        mock.push_program_response("hdiutil", ProcessOutput::failed(1));

        let administrator = Administrator::default();
        let err = run_macos_dmg_installer_with_privileges(
            &installer,
            Path::new("/Applications/GWT.app/Contents/MacOS/gwt"),
            true,
            &mock,
            &|command| administrator.allow(command),
        )
        .unwrap_err();

        assert!(
            err.contains("hdiutil attach exited with exit status: 1"),
            "got: {err}"
        );
        let hdiutil = mock.requests_for("hdiutil");
        assert_eq!(hdiutil.len(), 1, "detach must not run after attach failure");
        let attach_args = hdiutil[0].args_lossy();
        assert_eq!(attach_args[0], "attach");
        assert!(attach_args.contains(&"-nobrowse".to_string()));
        assert!(attach_args.contains(&"-readonly".to_string()));
        assert!(attach_args.contains(&"-mountpoint".to_string()));
    }

    #[test]
    fn run_macos_dmg_installer_detaches_with_force_after_install_failure() {
        let _guard = DMG_MOUNT_MUTEX
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let installer = temp.path().join("gwt.dmg");
        fs::write(&installer, b"dmg").unwrap();
        let mock = MockProcessExecutor::new();
        // attach succeeds, but the (mock) mount point stays empty so the
        // install step fails before any privileged shell runs.
        mock.push_program_response("hdiutil", ProcessOutput::succeeded());
        mock.push_program_response("hdiutil", ProcessOutput::succeeded());

        let administrator = Administrator::default();
        let err = run_macos_dmg_installer_with_privileges(
            &installer,
            Path::new("/usr/local/bin/gwt"),
            true,
            &mock,
            &|command| administrator.allow(command),
        )
        .unwrap_err();

        assert!(
            err.contains("does not contain an .app bundle"),
            "got: {err}"
        );
        let hdiutil = mock.requests_for("hdiutil");
        assert_eq!(hdiutil.len(), 2, "attach then detach");
        let detach_args = hdiutil[1].args_lossy();
        assert_eq!(detach_args[0], "detach");
        assert!(detach_args.contains(&"-force".to_string()));
        assert_eq!(administrator.times_asked(), 0);
    }

    #[test]
    fn run_macos_dmg_installer_uses_shell_for_writable_bundle() {
        let _guard = DMG_MOUNT_MUTEX
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let target_app = temp.path().join("GWT.app");
        fs::create_dir_all(target_app.join("Contents/MacOS")).unwrap();
        let executor = DmgFixtureExecutor {
            mock: MockProcessExecutor::new(),
            #[cfg(unix)]
            lock_bundle_on_attach: None,
        };
        executor
            .mock
            .set_default_response(ProcessOutput::succeeded());

        let administrator = Administrator::default();
        let installed = run_macos_dmg_installer_with_privileges(
            &temp.path().join("gwt.dmg"),
            &target_app.join("Contents/MacOS/gwt"),
            false,
            &executor,
            &|command| administrator.allow(command),
        )
        .unwrap();

        assert_eq!(installed, target_app);
        assert_eq!(administrator.times_asked(), 0);
        let requests = executor.mock.requests_for("/bin/sh");
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].args_lossy()[0], "-c");
        assert!(requests[0].args_lossy()[1].contains("/usr/bin/ditto"));

        // The mounted version answers before the installed one is touched.
        for name in ["gwt", "gwtd"] {
            let asked = executor.mock.requests_for(name);
            assert_eq!(asked.len(), 1, "{name}");
            assert_eq!(asked[0].args_lossy(), ["--version"]);
        }
    }

    /// The new bundle is already in place, so a mount that will not detach
    /// must not stop the restart.
    #[test]
    fn run_macos_dmg_installer_succeeds_when_only_the_detach_fails() {
        let _guard = DMG_MOUNT_MUTEX
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let target_app = temp.path().join("GWT.app");
        fs::create_dir_all(target_app.join("Contents/MacOS")).unwrap();
        let executor = DmgFixtureExecutor {
            mock: MockProcessExecutor::new(),
            #[cfg(unix)]
            lock_bundle_on_attach: None,
        };
        executor
            .mock
            .set_default_response(ProcessOutput::succeeded());
        executor
            .mock
            .push_program_response("hdiutil", ProcessOutput::succeeded());
        executor
            .mock
            .push_program_response("hdiutil", ProcessOutput::failed(1));

        let administrator = Administrator::default();
        let installed = run_macos_dmg_installer_with_privileges(
            &temp.path().join("gwt.dmg"),
            &target_app.join("Contents/MacOS/gwt"),
            false,
            &executor,
            &|command| administrator.allow(command),
        );

        assert_eq!(installed, Ok(target_app));
        assert_eq!(executor.mock.requests_for("hdiutil").len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn run_macos_dmg_installer_elevates_for_unwritable_parent_on_manual_apply() {
        use std::os::unix::fs::PermissionsExt;

        if unsafe { libc::geteuid() } == 0 {
            return; // root bypasses directory mode bits.
        }
        let _guard = DMG_MOUNT_MUTEX
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let applications = temp.path().join("Applications");
        let target_app = applications.join("GWT.app");
        fs::create_dir_all(target_app.join("Contents/MacOS")).unwrap();
        fs::set_permissions(&applications, fs::Permissions::from_mode(0o555)).unwrap();
        let executor = DmgFixtureExecutor {
            mock: MockProcessExecutor::new(),
            lock_bundle_on_attach: None,
        };
        executor
            .mock
            .set_default_response(ProcessOutput::succeeded());

        let administrator = Administrator::default();
        let result = run_macos_dmg_installer_with_privileges(
            &temp.path().join("gwt.dmg"),
            &target_app.join("Contents/MacOS/gwt"),
            true,
            &executor,
            &|command| administrator.allow(command),
        );
        fs::set_permissions(&applications, fs::Permissions::from_mode(0o755)).unwrap();

        result.unwrap();
        assert_eq!(administrator.times_asked(), 1);
        assert!(administrator.asked.borrow()[0].contains("/usr/bin/ditto"));
        assert!(executor.mock.requests_for("osascript").is_empty());
        assert!(executor.mock.requests_for("/bin/sh").is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn automatic_installer_helper_rechecks_bundle_permissions_after_mount() {
        use std::os::unix::fs::PermissionsExt;

        if unsafe { libc::geteuid() } == 0 {
            return; // root bypasses directory mode bits.
        }
        let _guard = DMG_MOUNT_MUTEX
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let target_app = temp.path().join("GWT.app");
        fs::create_dir_all(target_app.join("Contents/MacOS")).unwrap();
        let args_file = temp.path().join("args.json");
        UpdateManager::new()
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"))
            .write_restart_args_file_with_elevation(&args_file, Vec::new(), false)
            .unwrap();
        let executor = DmgFixtureExecutor {
            mock: MockProcessExecutor::new(),
            lock_bundle_on_attach: Some(target_app.clone()),
        };
        executor
            .mock
            .set_default_response(ProcessOutput::succeeded());
        executor
            .mock
            .push_program_response("kill", ProcessOutput::failed(1));

        let result = internal_run_installer_with_executor(
            4242,
            &target_app.join("Contents/MacOS/gwt"),
            &temp.path().join("gwt.dmg"),
            InstallerKind::MacDmg,
            &args_file,
            &executor,
        );
        fs::set_permissions(&target_app, fs::Permissions::from_mode(0o755)).unwrap();

        assert!(result
            .unwrap_err()
            .contains("requires elevated permissions"));
        assert_eq!(
            executor.mock.requests_for("hdiutil").len(),
            2,
            "attach then detach"
        );
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[test]
    fn automatic_installer_helper_rejects_always_privileged_packages() {
        let temp = tempfile::tempdir().unwrap();
        let args_file = temp.path().join("args.json");
        fs::write(&args_file, br#"{"args":[],"allow_elevation":false}"#).unwrap();
        let mock = MockProcessExecutor::new();
        mock.set_default_response(ProcessOutput::failed(1));
        let kind = if cfg!(target_os = "macos") {
            InstallerKind::MacPkg
        } else {
            InstallerKind::WindowsMsi
        };

        let err = internal_run_installer_with_executor(
            4242,
            &temp.path().join("gwt"),
            &temp.path().join("installer"),
            kind,
            &args_file,
            &mock,
        )
        .unwrap_err();

        assert!(err.contains("requires elevated permissions"), "got: {err}");
        assert_eq!(mock.request_count(), 1, "only the PID probe may run");
    }

    #[test]
    fn restart_args_legacy_files_allow_elevation() {
        let legacy: RestartArgsFile = serde_json::from_str(r#"{"args":[]}"#).unwrap();
        let value = serde_json::to_value(legacy).unwrap();
        assert_eq!(value["allow_elevation"], true);
    }

    #[test]
    fn run_windows_msi_with_uac_elevates_via_powershell_start_process() {
        let mock = MockProcessExecutor::new();
        mock.push_program_response("powershell", ProcessOutput::succeeded());

        run_windows_msi_with_uac(Path::new("C:/temp/gwt-windows-x86_64.msi"), &mock)
            .expect("msi install");

        let requests = mock.requests_for("powershell");
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].mode, ExecutionMode::Status);
        let args = requests[0].args_lossy();
        assert_eq!(args[0], "-NoProfile");
        assert_eq!(args[1], "-Command");
        assert!(
            args[2].starts_with(
                "$ErrorActionPreference = 'Stop'; $msi = Start-Process msiexec.exe -Verb RunAs -Wait -PassThru -ArgumentList @("
            ) && args[2].ends_with("); exit $msi.ExitCode"),
            "got: {}",
            args[2]
        );
        assert!(
            args[2].contains(
                "'/i', 'C:/temp/gwt-windows-x86_64.msi', '/passive', '/norestart', 'GWT_ALLOW_LEGACY_MIGRATION=1'"
            ),
            "got: {}",
            args[2]
        );
    }

    #[test]
    fn run_windows_msi_with_uac_reports_nonzero_exit() {
        let mock = MockProcessExecutor::new();
        mock.push_program_response("powershell", ProcessOutput::failed(1603));

        let err = run_windows_msi_with_uac(Path::new("C:/temp/gwt.msi"), &mock).unwrap_err();
        assert_eq!(err, "msiexec exited with exit status: 1603");
    }

    #[test]
    fn automatic_windows_msi_uses_normal_permissions_without_migration() {
        let mock = MockProcessExecutor::new();
        mock.push_program_response("msiexec.exe", ProcessOutput::succeeded());
        run_windows_msi_with_eligibility(Path::new("staged/gwt.msi"), false, Ok(()), &mock)
            .unwrap();
        let requests = mock.requests_for("msiexec.exe");
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].args_lossy(),
            ["/i", "staged/gwt.msi", "/quiet", "/norestart"]
        );
        assert!(mock.requests_for("powershell").is_empty());
    }

    #[test]
    fn automatic_windows_msi_refuses_unknown_scope_without_starting_installer() {
        let mock = MockProcessExecutor::new();
        let err = run_windows_msi_with_eligibility(
            Path::new("staged/gwt.msi"),
            false,
            Err("Windows MSI installation scope could not be verified".into()),
            &mock,
        )
        .unwrap_err();
        assert!(err.contains("scope could not be verified"));
        assert_eq!(mock.request_count(), 0);
    }

    #[test]
    fn automatic_windows_msi_preserves_success_requiring_reboot_and_reports_failure() {
        let installer = Path::new("staged/gwt.msi");
        let mock = MockProcessExecutor::new();
        mock.push_program_response("msiexec.exe", ProcessOutput::failed(3010));
        assert_eq!(
            run_windows_msi_with_eligibility(installer, false, Ok(()), &mock).unwrap(),
            MsiOutcome::OsRestartRequired
        );
        mock.push_program_response("powershell", ProcessOutput::failed(3010));
        assert_eq!(
            run_windows_msi_with_eligibility(installer, true, Err("machine".into()), &mock)
                .unwrap(),
            MsiOutcome::OsRestartRequired,
            "the elevated installer hands its exit code on"
        );
        mock.push_program_response("msiexec.exe", ProcessOutput::failed(1603));
        assert!(
            run_windows_msi_with_eligibility(installer, false, Ok(()), &mock)
                .unwrap_err()
                .contains("1603")
        );
    }

    #[test]
    fn manual_windows_msi_retains_explicit_legacy_migration() {
        let mock = MockProcessExecutor::new();
        mock.push_program_response("powershell", ProcessOutput::succeeded());
        run_windows_msi_with_eligibility(
            Path::new("staged/gwt.msi"),
            true,
            Err("Legacy Program Files installation requires manual migration".into()),
            &mock,
        )
        .unwrap();
        let requests = mock.requests_for("powershell");
        assert_eq!(requests.len(), 1);
        assert!(requests[0].args_lossy()[2].contains("-Verb RunAs"));
        assert!(requests[0].args_lossy()[2].contains("GWT_ALLOW_LEGACY_MIGRATION=1"));
    }

    #[test]
    fn internal_apply_update_with_executor_replaces_binaries_and_restarts() {
        let temp = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(temp.path());
        let marker = UpdateResumeMarker {
            restart_args: vec!["update".to_string()],
            started_at: UtcTimestamp::now().to_rfc3339(),
            helper_pid: Some(std::process::id()),
            ..sample_resume_marker()
        };
        persist_update_resume_marker(&marker).unwrap();
        let target_dir = temp.path().join("install");
        let source_dir = crate::paths::gwt_updates_dir().join(format!("v{}", marker.to_version));
        fs::create_dir_all(&target_dir).unwrap();
        fs::create_dir_all(&source_dir).unwrap();
        let target_exe = target_dir.join("gwt");
        let target_daemon = target_dir.join("gwtd");
        let source_exe = source_dir.join("gwt");
        let source_daemon = source_dir.join("gwtd");
        fs::write(&target_exe, b"old-gwt").unwrap();
        fs::write(&target_daemon, b"old-gwtd").unwrap();
        fs::write(&source_exe, b"new-gwt").unwrap();
        fs::write(&source_daemon, b"new-gwtd").unwrap();

        let args_file = temp.path().join("restart-args.json");
        write_json_atomic(
            &args_file,
            &RestartArgsFile {
                args: marker.restart_args.clone(),
                cwd: String::new(),
                allow_elevation: true,
            },
        )
        .unwrap();

        // A concurrent GUI launch must not delete the CLI helper's payload.
        assert!(settle_update_resume_marker(&marker.from_version, UtcTimestamp::now()).is_none());
        assert_eq!(load_update_resume_marker(), Some(marker.clone()));
        assert!(source_exe.exists());

        let mock = MockProcessExecutor::new();
        // PID probe: report "already exited" for either platform's probe.
        mock.push_program_response("kill", ProcessOutput::failed(1));
        mock.push_program_response("powershell", ProcessOutput::failed(1));
        for new_exe in [&source_exe, &source_daemon] {
            mock.push_program_response(new_exe.to_string_lossy(), ProcessOutput::succeeded());
        }
        // Restart spawn of the replaced executable.
        mock.push_program_response(target_exe.to_string_lossy(), ProcessOutput::spawned());

        internal_apply_update_with_executor(4242, &target_exe, &source_exe, &args_file, &mock)
            .expect("apply update");

        assert_eq!(fs::read(&target_exe).unwrap(), b"new-gwt");
        assert_eq!(fs::read(&target_daemon).unwrap(), b"new-gwtd");
        assert_eq!(load_update_resume_marker().unwrap().helper_pid, None);
        let restart = mock.requests().into_iter().last().expect("restart spawn");
        assert_eq!(restart.program, target_exe.as_os_str());
        assert_eq!(restart.mode, ExecutionMode::Spawn);
        assert_eq!(restart.args_lossy(), vec!["update"]);
        let log = fs::read_to_string(update_log_path()).unwrap();
        let stages: Vec<String> = log
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter_map(|entry| entry["stage"].as_str().map(str::to_owned))
            .collect();
        assert_eq!(stages, ["apply_start", "swap_start", "swap_complete"]);
    }

    /// logs-window FR-010: Logs shows what the updater wrote.
    #[test]
    fn the_update_log_reads_back_as_log_records() {
        let home = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(home.path());
        assert!(update_log_records(10).is_empty());
        let logs = crate::paths::gwt_logs_dir();
        fs::create_dir_all(&logs).unwrap();
        fs::write(
            logs.join("update-2026-12-01.log"),
            "{\"ts\":\"2026-12-01T00:00:00Z\",\"stage\":\"download_start\",\"version\":\"9.1.0\"}\nnot json\n",
        )
        .unwrap();
        log_update_event("fail", &[("reason", "no space left"), ("version", "9.2.0")]);
        let records = update_log_records(10);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].message, "Update download start");
        assert_eq!(records[0].fields["version"], "9.1.0");
        assert_eq!(records[1].message, "Update fail: no space left");
        assert_eq!(records[1].severity, crate::logging::LogLevel::Error);
        assert!(records[1].project_scope.is_none());
        assert_ne!(records[0].id, records[1].id);
        let latest = update_log_records(1);
        assert_eq!(latest.len(), 1);
        assert_eq!(latest[0].message, "Update fail: no space left");
    }

    #[test]
    fn issue_3807_internal_apply_failure_is_recorded_in_the_update_log() {
        let temp = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(temp.path());
        let target_exe = temp.path().join("install").join("gwt");
        fs::create_dir_all(target_exe.parent().unwrap()).unwrap();
        fs::write(&target_exe, b"old-gwt").unwrap();
        let args_file = temp.path().join("restart-args.json");
        write_json_atomic(
            &args_file,
            &RestartArgsFile {
                args: vec!["--no-tray".to_string()],
                cwd: String::new(),
                allow_elevation: true,
            },
        )
        .unwrap();
        let mock = MockProcessExecutor::new();
        mock.push_program_response("kill", ProcessOutput::failed(1));
        mock.push_program_response("powershell", ProcessOutput::failed(1));
        mock.push_program_response(target_exe.to_string_lossy(), ProcessOutput::spawned());

        let missing_source = temp.path().join("missing").join("gwt");
        let err = internal_apply_update_with_executor(
            4242,
            &target_exe,
            &missing_source,
            &args_file,
            &mock,
        )
        .expect_err("missing payload must fail");

        assert_eq!(fs::read(&target_exe).unwrap(), b"old-gwt");
        let log = fs::read_to_string(update_log_path()).unwrap();
        let entries: Vec<serde_json::Value> = log
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        let stages: Vec<&str> = entries
            .iter()
            .filter_map(|entry| entry["stage"].as_str())
            .collect();
        assert_eq!(
            stages,
            ["apply_start", "swap_start", "reopened_previous", "fail"]
        );
        assert_eq!(entries[3]["reason"], err.as_str());
    }

    #[test]
    fn a_new_version_that_does_not_start_never_replaces_the_old_one() {
        let temp = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(temp.path());
        let target_exe = temp.path().join("install").join("gwt");
        let source_exe = temp.path().join("payload").join("gwt");
        let args_file = temp.path().join("restart-args.json");
        for (exe, version) in [(&target_exe, "old"), (&source_exe, "new")] {
            fs::create_dir_all(exe.parent().unwrap()).unwrap();
            fs::write(exe, version).unwrap();
            fs::write(exe.with_file_name("gwtd"), version).unwrap();
        }
        let source_daemon = source_exe.with_file_name("gwtd");
        let apply = |gwt: Result<ProcessOutput, String>, gwtd: ProcessOutput| {
            write_json_atomic(
                &args_file,
                &RestartArgsFile {
                    args: vec!["--no-tray".to_string()],
                    cwd: String::new(),
                    allow_elevation: false,
                },
            )
            .unwrap();
            let mock = MockProcessExecutor::new();
            // The probe finds no process.
            mock.set_default_response(ProcessOutput::failed(1));
            match gwt {
                Ok(output) => mock.push_program_response(source_exe.to_string_lossy(), output),
                Err(error) => mock.push_program_error(source_exe.to_string_lossy(), error),
            }
            mock.push_program_response(source_daemon.to_string_lossy(), gwtd);
            mock.push_program_response(target_exe.to_string_lossy(), ProcessOutput::spawned());
            let result = internal_apply_update_with_executor(
                4242,
                &target_exe,
                &source_exe,
                &args_file,
                &mock,
            );
            (
                result,
                mock.requests_for(&target_exe.to_string_lossy()).len(),
            )
        };

        for (gwt, gwtd) in [
            (Err("Exec format error".into()), ProcessOutput::succeeded()),
            (Ok(ProcessOutput::failed(1)), ProcessOutput::succeeded()),
            (Ok(ProcessOutput::succeeded()), ProcessOutput::failed(1)),
        ] {
            let (result, reopened) = apply(gwt, gwtd);
            let error = result.expect_err("a broken version must be refused");
            assert!(error.contains("does not start"), "{error}");
            assert_eq!(fs::read(&target_exe).unwrap(), b"old");
            assert_eq!(fs::read(target_exe.with_file_name("gwtd")).unwrap(), b"old");
            assert_eq!(reopened, 1, "the old gwt comes back");
        }

        // One from before v9.185.0 does not know `--version`, but it starts.
        let (result, _) = apply(Ok(ProcessOutput::failed(2)), ProcessOutput::succeeded());
        result.expect("a person can go back to it");
        assert_eq!(fs::read(&target_exe).unwrap(), b"new");
        let refused = apply(Ok(ProcessOutput::failed(2)), ProcessOutput::failed(2)).0;
        assert!(refused.unwrap_err().contains("does not start"));

        // Slow is not broken: a busy device must still get its update.
        let slow = ProcessOutput {
            timed_out: true,
            ..ProcessOutput::failed(1)
        };
        apply(Ok(slow), ProcessOutput::succeeded()).0.unwrap();
        assert_eq!(fs::read(&target_exe).unwrap(), b"new");
    }

    #[test]
    fn a_retry_keeps_the_backup_when_it_is_the_only_copy() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("gwt");
        let source = temp.path().join("new-gwt");
        fs::write(&source, b"new").unwrap();
        fs::write(temp.path().join("gwt.old"), b"old").unwrap();
        stage_replacement(&target, &source).unwrap();
        assert_eq!(fs::read(temp.path().join("gwt.old")).unwrap(), b"old");
    }

    #[test]
    fn a_failed_apply_reopens_the_old_gwt_only_after_it_has_exited() {
        let temp = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(temp.path());
        let target_exe = temp.path().join("install").join("gwt");
        fs::create_dir_all(target_exe.parent().unwrap()).unwrap();
        fs::write(&target_exe, b"old-gwt").unwrap();
        let args_file = temp.path().join("restart-args.json");
        let apply = |args: &[&str]| {
            write_json_atomic(
                &args_file,
                &RestartArgsFile {
                    args: args.iter().map(|arg| arg.to_string()).collect(),
                    cwd: String::new(),
                    allow_elevation: false,
                },
            )
            .unwrap();
            let mock = MockProcessExecutor::new();
            // The probe finds no process.
            mock.set_default_response(ProcessOutput::failed(1));
            mock.push_program_response(target_exe.to_string_lossy(), ProcessOutput::spawned());
            let payload = temp.path().join("missing").join("gwt");
            internal_apply_update_with_executor(4242, &target_exe, &payload, &args_file, &mock)
                .expect_err("missing payload must fail");
            mock.requests_for(&target_exe.to_string_lossy())
        };

        let reopened = apply(&["--no-tray"]);
        assert_eq!(reopened.len(), 1);
        assert_eq!(reopened[0].mode, ExecutionMode::Spawn);
        assert_eq!(reopened[0].args_lossy(), ["--no-tray"]);
        assert!(
            apply(&["update"]).is_empty(),
            "`gwt update` has no app to bring back"
        );
    }

    #[test]
    fn payload_downloads_are_limited_by_silence_not_by_duration() {
        // A 10-second limit on the whole transfer failed every slow connection.
        let client = format!("{:?}", UpdateManager::new().client);
        assert!(
            client.contains(&format!("read_timeout: {DOWNLOAD_STALL_TIMEOUT:?}")),
            "{client}"
        );
        assert!(
            !client.contains(&format!("timeout: {REQUEST_TIMEOUT:?}")),
            "{client}"
        );
    }

    #[test]
    fn windows_helper_file_name_avoids_uac_installer_detection_keywords() {
        // #3018: spawning a manifest-less exe whose name matches UAC
        // installer-detection keywords fails with os error 740.
        let name = helper_file_name("windows", Some("gwt.exe")).to_lowercase();
        for keyword in ["update", "setup", "install", "patch"] {
            assert!(
                !name.contains(keyword),
                "windows helper name {name:?} contains UAC installer-detection keyword {keyword:?}"
            );
        }
        assert!(name.ends_with(".exe"));
    }

    #[test]
    fn non_windows_helper_file_name_derives_from_current_exe() {
        assert_eq!(
            helper_file_name("linux", Some("gwt")),
            "gwt.update-helper".to_string()
        );
        assert_eq!(
            helper_file_name("linux", None),
            "gwt.update-helper".to_string()
        );
    }

    #[test]
    fn choose_apply_plan_prefers_macos_dmg_installer() {
        let platform = Platform {
            os: "macos".to_string(),
            arch: "aarch64".to_string(),
        };

        let plan = choose_apply_plan(
            &platform,
            None,
            Some("https://example.com/gwt-macos-arm64.tar.gz"),
            Some("https://example.com/gwt_7.1.0_aarch64.dmg"),
        );

        assert_eq!(
            plan,
            Some(ApplyPlan::Installer {
                url: "https://example.com/gwt_7.1.0_aarch64.dmg".to_string(),
                kind: InstallerKind::MacDmg,
            })
        );
    }

    #[test]
    fn portable_asset_name_matches_release_contract() {
        let linux_aarch64 = Platform {
            os: "linux".to_string(),
            arch: "aarch64".to_string(),
        };
        let macos_arm64 = Platform {
            os: "macos".to_string(),
            arch: "aarch64".to_string(),
        };
        let windows_x64 = Platform {
            os: "windows".to_string(),
            arch: "x86_64".to_string(),
        };

        assert_eq!(
            linux_aarch64.portable_asset_name().as_deref(),
            Some("gwt-linux-aarch64.tar.gz")
        );
        assert_eq!(
            macos_arm64.portable_asset_name().as_deref(),
            Some("gwt-macos-arm64.tar.gz")
        );
        assert_eq!(
            windows_x64.portable_asset_name().as_deref(),
            Some("gwt-windows-x86_64.zip")
        );
    }

    #[test]
    fn shared_release_contract_exposes_current_stable_bundle_assets() {
        assert_eq!(
            crate::release_contract::portable_asset_name("windows", "x86_64").as_deref(),
            Some("gwt-windows-x86_64.zip")
        );
        assert_eq!(
            crate::release_contract::installer_asset_name("windows", "x86_64").as_deref(),
            Some("gwt-windows-x86_64.msi")
        );
        assert_eq!(
            crate::release_contract::installer_asset_name("macos", "aarch64").as_deref(),
            Some("gwt-macos-arm64.dmg")
        );
        assert_eq!(
            crate::release_contract::bundle_binary_names("windows").expect("bundle binaries"),
            vec!["gwt.exe".to_string(), "gwtd.exe".to_string()]
        );
    }

    #[test]
    fn docker_linux_bundle_asset_name_normalizes_common_arch_aliases() {
        assert_eq!(
            docker_linux_bundle_asset_name("amd64").as_deref(),
            Ok("gwt-linux-x86_64.tar.gz")
        );
        assert_eq!(
            docker_linux_bundle_asset_name("arm64/v8").as_deref(),
            Ok("gwt-linux-aarch64.tar.gz")
        );
        assert!(docker_linux_bundle_asset_name("ppc64le").is_err());
    }

    #[test]
    fn choose_apply_plan_prefers_portable_for_macos_cli_install() {
        let temp = tempfile::tempdir().unwrap();
        let current_exe = temp.path().join("gwt");
        let platform = Platform {
            os: "macos".to_string(),
            arch: "aarch64".to_string(),
        };

        let plan = choose_apply_plan(
            &platform,
            Some(&current_exe),
            Some("https://example.com/gwt-macos-arm64.tar.gz"),
            Some("https://example.com/gwt_7.1.0_aarch64.dmg"),
        );

        assert_eq!(
            plan,
            Some(ApplyPlan::Portable {
                url: "https://example.com/gwt-macos-arm64.tar.gz".to_string(),
            })
        );
    }

    #[test]
    fn choose_apply_plan_falls_back_to_installer_for_nonwritable_macos_cli_install() {
        let platform = Platform {
            os: "macos".to_string(),
            arch: "aarch64".to_string(),
        };

        let plan = choose_apply_plan_with_writable(
            &platform,
            false,
            false,
            Some("https://example.com/gwt-macos-arm64.tar.gz"),
            Some("https://example.com/gwt_7.1.0_aarch64.dmg"),
        );

        assert_eq!(
            plan,
            Some(ApplyPlan::Installer {
                url: "https://example.com/gwt_7.1.0_aarch64.dmg".to_string(),
                kind: InstallerKind::MacDmg,
            })
        );
    }

    #[test]
    fn choose_apply_plan_prefers_installer_for_windows_per_user_msi_install() {
        let temp = tempfile::tempdir().unwrap();
        let local_app_data = temp.path().join("AppData").join("Local");
        let current_exe = local_app_data.join("Programs").join("GWT").join("gwt.exe");
        fs::create_dir_all(current_exe.parent().unwrap()).unwrap();

        let _local_app_data =
            crate::test_support::ScopedEnvOverride::set("LOCALAPPDATA", &local_app_data);

        let plan = choose_apply_plan(
            &Platform {
                os: "windows".to_string(),
                arch: "x86_64".to_string(),
            },
            Some(&current_exe),
            Some("https://example.com/gwt-windows-x86_64.zip"),
            Some("https://example.com/gwt-windows-x86_64.msi"),
        );

        assert_eq!(
            plan,
            Some(ApplyPlan::Installer {
                url: "https://example.com/gwt-windows-x86_64.msi".to_string(),
                kind: InstallerKind::WindowsMsi,
            })
        );
    }

    #[test]
    fn choose_apply_plan_windows_installer_preference_falls_back_to_portable_when_installer_url_is_unsupported(
    ) {
        let temp = tempfile::tempdir().unwrap();
        let local_app_data = temp.path().join("AppData").join("Local");
        let current_exe = local_app_data.join("Programs").join("GWT").join("gwt.exe");
        fs::create_dir_all(current_exe.parent().unwrap()).unwrap();

        let _local_app_data =
            crate::test_support::ScopedEnvOverride::set("LOCALAPPDATA", &local_app_data);

        let plan = choose_apply_plan(
            &Platform {
                os: "windows".to_string(),
                arch: "x86_64".to_string(),
            },
            Some(&current_exe),
            Some("https://example.com/gwt-windows-x86_64.zip"),
            Some("https://example.com/gwt_7.1.0_aarch64.dmg"),
        );

        assert_eq!(
            plan,
            Some(ApplyPlan::Portable {
                url: "https://example.com/gwt-windows-x86_64.zip".to_string(),
            })
        );
    }

    #[test]
    fn choose_apply_plan_prefers_installer_for_legacy_program_files_windows_install() {
        let temp = tempfile::tempdir().unwrap();
        let current_exe = temp
            .path()
            .join("Program Files")
            .join("GWT")
            .join("gwt.exe");
        fs::create_dir_all(current_exe.parent().unwrap()).unwrap();

        let plan = choose_apply_plan(
            &Platform {
                os: "windows".to_string(),
                arch: "x86_64".to_string(),
            },
            Some(&current_exe),
            Some("https://example.com/gwt-windows-x86_64.zip"),
            Some("https://example.com/gwt-windows-x86_64.msi"),
        );

        assert_eq!(
            plan,
            Some(ApplyPlan::Installer {
                url: "https://example.com/gwt-windows-x86_64.msi".to_string(),
                kind: InstallerKind::WindowsMsi,
            })
        );
    }

    #[test]
    fn resolve_macos_restart_executable_scans_applications_for_matching_binary() {
        let temp = tempfile::tempdir().unwrap();
        let other_bundle = temp.path().join("Other.app").join("Contents").join("MacOS");
        fs::create_dir_all(&other_bundle).unwrap();
        fs::write(other_bundle.join("other"), b"bin").unwrap();

        let gwt_bundle = temp.path().join("GWT.app").join("Contents").join("MacOS");
        fs::create_dir_all(&gwt_bundle).unwrap();
        fs::write(gwt_bundle.join("gwt"), b"bin").unwrap();

        let restart_exe =
            resolve_macos_restart_executable(temp.path(), Path::new("/usr/local/bin/gwt"), None);

        assert_eq!(restart_exe, gwt_bundle.join("gwt"));
    }

    #[test]
    fn resolve_windows_restart_executable_prefers_per_user_install_after_migration() {
        let temp = tempfile::tempdir().unwrap();
        let local_app_data = temp.path().join("AppData").join("Local");
        let migrated_exe = local_app_data.join("Programs").join("GWT").join("gwt.exe");
        fs::create_dir_all(migrated_exe.parent().unwrap()).unwrap();
        fs::write(&migrated_exe, b"new-binary").unwrap();

        let _local_app_data =
            crate::test_support::ScopedEnvOverride::set("LOCALAPPDATA", &local_app_data);

        let restart_exe = resolve_windows_restart_executable(
            &temp
                .path()
                .join("Program Files")
                .join("GWT")
                .join("gwt.exe"),
        );

        assert_eq!(restart_exe, migrated_exe);
    }

    #[test]
    fn windows_msi_argument_list_allows_legacy_migration() {
        assert_eq!(
            windows_msi_argument_list(Path::new("C:/temp/gwt-windows-x86_64.msi")),
            vec![
                "/i".to_string(),
                "C:/temp/gwt-windows-x86_64.msi".to_string(),
                "/passive".to_string(),
                "/norestart".to_string(),
                "GWT_ALLOW_LEGACY_MIGRATION=1".to_string(),
            ]
        );
    }

    #[test]
    fn build_macos_dmg_install_shell_cmd_swaps_after_successful_copy() {
        let script = build_macos_dmg_install_shell_cmd(
            Path::new("/Volumes/GWT/GWT.app"),
            Path::new("/Applications/GWT.app"),
            Path::new("/Applications/.gwt-update-new.app"),
            Path::new("/Applications/.gwt-update-old.app"),
        );

        assert!(script.contains("ditto '/Volumes/GWT/GWT.app' '/Applications/.gwt-update-new.app'"));
        assert!(script.contains("mv '/Applications/GWT.app' '/Applications/.gwt-update-old.app'"));
        assert!(script.contains("mv '/Applications/.gwt-update-new.app' '/Applications/GWT.app'"));
        assert!(!script.contains("rm -rf '/Applications/GWT.app'"));
    }

    #[test]
    fn find_installer_asset_url_prefers_contract_windows_msi() {
        let platform = Platform {
            os: "windows".to_string(),
            arch: "x86_64".to_string(),
        };
        let assets = vec![
            GitHubAsset {
                name: "gwt_7.1.0_x64_en-US.msi".to_string(),
                browser_download_url: "https://example.com/tauri.msi".to_string(),
                digest: None,
            },
            GitHubAsset {
                name: "gwt-wix-windows-x86_64.msi".to_string(),
                browser_download_url: "https://example.com/wix.msi".to_string(),
                digest: None,
            },
            GitHubAsset {
                name: "gwt-windows-x86_64.msi".to_string(),
                browser_download_url: "https://example.com/current.msi".to_string(),
                digest: None,
            },
        ];

        let url = find_installer_asset_url(&platform, &assets);
        assert_eq!(url.as_deref(), Some("https://example.com/current.msi"));
    }

    #[test]
    fn find_installer_asset_url_prefers_macos_arch_specific_dmg() {
        let platform = Platform {
            os: "macos".to_string(),
            arch: "aarch64".to_string(),
        };
        let assets = vec![
            GitHubAsset {
                name: "gwt_7.1.0_x64.dmg".to_string(),
                browser_download_url: "https://example.com/macos-x64.dmg".to_string(),
                digest: None,
            },
            GitHubAsset {
                name: "gwt_7.1.0_aarch64.dmg".to_string(),
                browser_download_url: "https://example.com/macos-arm64.dmg".to_string(),
                digest: None,
            },
        ];

        let url = find_installer_asset_url(&platform, &assets);
        assert_eq!(url.as_deref(), Some("https://example.com/macos-arm64.dmg"));
    }

    #[test]
    fn find_installer_asset_url_prefers_macos_arch_specific_contract_dmg_over_universal() {
        let platform = Platform {
            os: "macos".to_string(),
            arch: "aarch64".to_string(),
        };
        let assets = vec![
            GitHubAsset {
                name: "gwt-macos-universal.dmg".to_string(),
                browser_download_url: "https://example.com/universal.dmg".to_string(),
                digest: None,
            },
            GitHubAsset {
                name: "gwt-macos-x86_64.dmg".to_string(),
                browser_download_url: "https://example.com/x86_64.dmg".to_string(),
                digest: None,
            },
            GitHubAsset {
                name: "gwt-macos-arm64.dmg".to_string(),
                browser_download_url: "https://example.com/arm64.dmg".to_string(),
                digest: None,
            },
        ];

        let url = find_installer_asset_url(&platform, &assets);
        assert_eq!(url.as_deref(), Some("https://example.com/arm64.dmg"));
    }

    #[test]
    fn find_installer_asset_url_does_not_cross_select_macos_dmg() {
        let platform = Platform {
            os: "macos".to_string(),
            arch: "aarch64".to_string(),
        };
        let assets = vec![GitHubAsset {
            name: "gwt-macos-x86_64.dmg".to_string(),
            browser_download_url: "https://example.com/x86_64.dmg".to_string(),
            digest: None,
        }];

        assert!(find_installer_asset_url(&platform, &assets).is_none());
    }

    #[test]
    fn find_extracted_bundle_binaries_requires_primary_and_daemon() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("gwt"), b"bundle-gwt").unwrap();

        let err = find_extracted_bundle_binaries(temp.path(), "gwt")
            .expect_err("bundle without gwtd companion must fail");
        assert!(
            err.contains("gwtd"),
            "missing daemon companion must be named in the error, got: {err}"
        );
    }

    #[test]
    fn apply_replacement_plan_rolls_back_when_later_bundle_swap_fails() {
        let temp = tempfile::tempdir().unwrap();
        let install_dir = temp.path().join("install");
        let bundle_dir = temp.path().join("bundle");
        fs::create_dir_all(&install_dir).unwrap();
        fs::create_dir_all(&bundle_dir).unwrap();

        let target_gwt = install_dir.join("gwt");
        let target_gwtd = install_dir.join("gwtd");
        let source_gwt = bundle_dir.join("gwt");
        let source_gwtd = bundle_dir.join("gwtd");

        fs::write(&target_gwt, b"old-gwt").unwrap();
        fs::write(&target_gwtd, b"old-gwtd").unwrap();
        fs::write(&source_gwt, b"new-gwt").unwrap();
        fs::write(&source_gwtd, b"new-gwtd").unwrap();

        let replacements = stage_replacement_plan(&[
            (target_gwt.as_path(), source_gwt.as_path()),
            (target_gwtd.as_path(), source_gwtd.as_path()),
        ])
        .expect("stage bundle replacements");

        let mut calls = 0usize;
        let err = apply_replacement_plan_with(&replacements, |target, backup, tmp| {
            calls += 1;
            if calls == 1 {
                replace_paths(target, backup, tmp)
            } else {
                Err(io::Error::other("simulated second swap failure"))
            }
        })
        .expect_err("second replacement failure must bubble up");

        assert!(
            err.contains("simulated second swap failure"),
            "expected injected failure, got: {err}"
        );
        assert_eq!(fs::read_to_string(&target_gwt).unwrap(), "old-gwt");
        assert_eq!(fs::read_to_string(&target_gwtd).unwrap(), "old-gwtd");
    }

    #[cfg(unix)]
    #[test]
    fn find_extracted_binary_skips_unreadable_dirs() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let readable = root.join("readable");
        let nested = readable.join("nested");
        fs::create_dir_all(&nested).unwrap();
        let expected = nested.join("gwt");
        fs::write(&expected, b"bin").unwrap();

        let unreadable = root.join("unreadable");
        fs::create_dir_all(&unreadable).unwrap();
        let mut unreadable_perms = fs::metadata(&unreadable).unwrap().permissions();
        unreadable_perms.set_mode(0o000);
        fs::set_permissions(&unreadable, unreadable_perms).unwrap();

        let found = find_extracted_binary(root, "gwt");

        // Restore permissions so tempfile cleanup can remove the directory.
        let mut restore_perms = fs::metadata(&unreadable).unwrap().permissions();
        restore_perms.set_mode(0o755);
        let _ = fs::set_permissions(&unreadable, restore_perms);

        assert_eq!(found.unwrap(), Some(expected));
    }

    #[test]
    fn cache_write_keeps_another_writers_temporary_file() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("update.json");
        let other_writer = temp.path().join(".update.json.tmp");
        fs::write(&other_writer, b"another writer's payload").unwrap();
        fs::write(&path, b"old cache").unwrap();
        let value = serde_json::json!({ "latest_version": "99.0.0" });

        write_json_atomic(&path, &value).unwrap();

        assert_eq!(
            fs::read(&other_writer).unwrap(),
            b"another writer's payload"
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(path).unwrap()).unwrap(),
            value
        );
    }

    #[test]
    fn failed_cache_write_removes_its_temporary_file_and_preserves_the_error() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("update.json");
        fs::create_dir(&path).unwrap();
        let probe = temp.path().join("rename-probe");
        fs::write(&probe, b"probe").unwrap();
        let expected = fs::rename(&probe, &path).unwrap_err();
        fs::remove_file(probe).unwrap();

        let error =
            write_json_atomic(&path, &serde_json::json!({ "version": "99.0.0" })).unwrap_err();

        assert_eq!(error.raw_os_error(), expected.raw_os_error());
        assert!(path.is_dir());
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }

    #[test]
    fn cache_round_trip_and_invalid_json_are_reported() {
        let temp = tempfile::tempdir().unwrap();
        let cache_path = temp.path().join("cache").join("update.json");
        let cache = UpdateCacheFile {
            checked_at: "2026-04-20T10:00:00Z".parse::<UtcTimestamp>().unwrap(),
            latest_version: Some("9.9.0".to_string()),
            release_url: Some("https://github.com/akiojin/gwt/releases/tag/v9.9.0".to_string()),
            portable_asset_url: Some("https://example.com/gwt-linux-x86_64.tar.gz".to_string()),
            installer_asset_url: Some("https://example.com/gwt-windows-x86_64.msi".to_string()),
            asset_url: Some("https://example.com/legacy.zip".to_string()),
        };

        write_cache(&cache_path, &cache).unwrap();
        let loaded = read_cache(&cache_path).unwrap();
        assert_eq!(loaded.latest_version.as_deref(), Some("9.9.0"));
        assert_eq!(
            loaded.portable_asset_url.as_deref(),
            Some("https://example.com/gwt-linux-x86_64.tar.gz")
        );
        assert_eq!(
            loaded.installer_asset_url.as_deref(),
            Some("https://example.com/gwt-windows-x86_64.msi")
        );

        let invalid_path = temp.path().join("broken.json");
        fs::write(&invalid_path, b"{not-json").unwrap();
        let err = read_cache(&invalid_path).unwrap_err();
        assert!(err.contains("Failed to parse update cache"));
    }

    #[test]
    fn state_from_cache_covers_missing_invalid_and_fallback_release_data() {
        let temp = tempfile::tempdir().unwrap();
        let mgr = UpdateManager::default()
            .with_cache_path(temp.path().join("cache").join("update.json"))
            .with_updates_dir(temp.path().join("updates"));
        let checked_at = "2026-04-20T11:00:00Z".parse::<UtcTimestamp>().unwrap();

        let missing = UpdateCacheFile {
            checked_at,
            latest_version: None,
            release_url: None,
            portable_asset_url: None,
            installer_asset_url: None,
            asset_url: None,
        };
        assert_eq!(
            mgr.state_from_cache(&missing, None),
            UpdateState::UpToDate {
                checked_at: Some(checked_at),
            }
        );

        let invalid = UpdateCacheFile {
            latest_version: Some("not-a-version".to_string()),
            ..missing.clone()
        };
        assert_eq!(
            mgr.state_from_cache(&invalid, None),
            UpdateState::UpToDate {
                checked_at: Some(checked_at),
            }
        );

        let older = UpdateCacheFile {
            latest_version: Some("0.1.0".to_string()),
            ..missing.clone()
        };
        assert_eq!(
            mgr.state_from_cache(&older, None),
            UpdateState::UpToDate {
                checked_at: Some(checked_at),
            }
        );

        let newer = UpdateCacheFile {
            latest_version: Some("99.0.0".to_string()),
            release_url: None,
            portable_asset_url: Some("https://example.com/gwt-portable.tar.gz".to_string()),
            installer_asset_url: Some("https://example.com/gwt-installer.msi".to_string()),
            asset_url: Some("https://example.com/gwt-legacy.zip".to_string()),
            ..missing
        };
        let exe_dir = temp.path().join("bin");
        std::fs::create_dir_all(&exe_dir).unwrap();
        let exe_path = exe_dir.join("gwt");
        std::fs::write(&exe_path, b"").unwrap();
        match mgr.state_from_cache(&newer, Some(&exe_path)) {
            UpdateState::Available {
                current,
                latest,
                release_url,
                asset_url,
                checked_at: seen_at,
            } => {
                assert_eq!(current, env!("CARGO_PKG_VERSION"));
                assert_eq!(latest, "99.0.0");
                assert_eq!(seen_at, checked_at);
                assert_eq!(
                    release_url,
                    "https://github.com/akiojin/gwt/releases/tag/v99.0.0"
                );
                assert_eq!(
                    asset_url.as_deref(),
                    Some("https://example.com/gwt-portable.tar.gz")
                );
            }
            other => panic!("expected cached available update, got {other:?}"),
        }
    }

    #[test]
    fn installer_url_selection_covers_legacy_and_unsupported_platforms() {
        let macos = Platform {
            os: "macos".to_string(),
            arch: "x86_64".to_string(),
        };
        let mac_assets = vec![GitHubAsset {
            name: "gwt-macos-x86_64.pkg".to_string(),
            browser_download_url: "https://example.com/macos.pkg".to_string(),
            digest: None,
        }];
        assert_eq!(
            find_installer_asset_url(&macos, &mac_assets).as_deref(),
            Some("https://example.com/macos.pkg")
        );

        let windows = Platform {
            os: "windows".to_string(),
            arch: "x86_64".to_string(),
        };
        let windows_assets = vec![GitHubAsset {
            name: "gwt-windows-x86_64.msi".to_string(),
            browser_download_url: "https://example.com/windows.msi".to_string(),
            digest: None,
        }];
        assert_eq!(
            find_installer_asset_url(&windows, &windows_assets).as_deref(),
            Some("https://example.com/windows.msi")
        );

        let linux = Platform {
            os: "linux".to_string(),
            arch: "x86_64".to_string(),
        };
        assert!(find_installer_asset_url(&linux, &windows_assets).is_none());
    }

    #[test]
    fn asset_and_installer_matching_cover_arch_and_suffix_variants() {
        assert!(asset_matches_arch("gwt-aarch64.dmg", "aarch64"));
        assert!(asset_matches_arch("gwt-amd64.msi", "x86_64"));
        assert!(!asset_matches_arch("gwt-aarch64.dmg", "x86_64"));
        assert!(asset_matches_arch("gwt-anything.pkg", "riscv64"));

        let macos = Platform {
            os: "macos".to_string(),
            arch: "aarch64".to_string(),
        };
        let windows = Platform {
            os: "windows".to_string(),
            arch: "x86_64".to_string(),
        };
        let linux = Platform {
            os: "linux".to_string(),
            arch: "x86_64".to_string(),
        };

        assert_eq!(
            installer_kind_for_url(&macos, "https://example.com/gwt.dmg"),
            Some(InstallerKind::MacDmg)
        );
        assert_eq!(
            installer_kind_for_url(&macos, "https://example.com/gwt.pkg"),
            Some(InstallerKind::MacPkg)
        );
        assert_eq!(
            installer_kind_for_url(&windows, "https://example.com/gwt.msi"),
            Some(InstallerKind::WindowsMsi)
        );
        assert_eq!(
            installer_kind_for_url(&linux, "https://example.com/gwt.tar.gz"),
            None
        );
    }

    #[test]
    fn choose_apply_plan_respects_platform_and_writability() {
        let linux = Platform {
            os: "linux".to_string(),
            arch: "x86_64".to_string(),
        };
        assert_eq!(
            choose_apply_plan_with_writable(
                &linux,
                false,
                true,
                Some("https://example.com/gwt-linux.tar.gz"),
                Some("https://example.com/gwt-windows.msi"),
            ),
            Some(ApplyPlan::Portable {
                url: "https://example.com/gwt-linux.tar.gz".to_string(),
            })
        );
        assert_eq!(
            choose_apply_plan_with_writable(
                &Platform {
                    os: "windows".to_string(),
                    arch: "x86_64".to_string(),
                },
                false,
                false,
                Some("https://example.com/gwt-linux.tar.gz"),
                Some("https://example.com/gwt-windows.msi"),
            ),
            Some(ApplyPlan::Installer {
                url: "https://example.com/gwt-windows.msi".to_string(),
                kind: InstallerKind::WindowsMsi,
            })
        );
        assert_eq!(
            choose_apply_plan_with_writable(&linux, false, false, None, None),
            None
        );
    }

    #[test]
    fn archive_and_binary_helpers_cover_error_flat_and_missing_layouts() {
        let temp = tempfile::tempdir().unwrap();
        let unsupported = temp.path().join("gwt.bin");
        fs::write(&unsupported, b"bin").unwrap();
        let err = extract_archive(&unsupported, temp.path()).unwrap_err();
        assert!(err.contains("Unsupported archive format"));

        let flat_binary = temp.path().join("gwt");
        fs::write(&flat_binary, b"bin").unwrap();
        assert_eq!(
            find_extracted_binary(temp.path(), "gwt").unwrap(),
            Some(flat_binary)
        );
        assert_eq!(find_extracted_binary(temp.path(), "missing").unwrap(), None);
    }

    #[test]
    fn prepare_update_handles_tarballs_and_empty_payloads() {
        let temp = tempfile::tempdir().unwrap();
        let mut mgr = UpdateManager::new()
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));

        let archive_path = temp.path().join("payload.tar.gz");
        {
            let archive_file = fs::File::create(&archive_path).unwrap();
            let encoder =
                flate2::write::GzEncoder::new(archive_file, flate2::Compression::default());
            let mut archive = tar::Builder::new(encoder);
            let binary_name = Platform::detect().binary_name();
            let daemon_name = companion_binary_name(&binary_name);
            let bytes = b"tar-gz-bin";
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            archive
                .append_data(&mut header, format!("nested/{binary_name}"), &bytes[..])
                .unwrap();
            let daemon_bytes = b"tar-gz-daemon";
            let mut daemon_header = tar::Header::new_gnu();
            daemon_header.set_size(daemon_bytes.len() as u64);
            daemon_header.set_mode(0o755);
            daemon_header.set_cksum();
            archive
                .append_data(
                    &mut daemon_header,
                    format!("nested/{daemon_name}"),
                    &daemon_bytes[..],
                )
                .unwrap();
            archive.into_inner().unwrap().finish().unwrap();
        }

        let tarball_url = serve_update_payload(
            &mut mgr,
            "/gwt.tar.gz",
            "200 OK",
            "application/gzip",
            fs::read(&archive_path).unwrap(),
        );
        let payload = mgr
            .prepare_update("99.0.5", &tarball_url)
            .expect("tarball payload");
        match payload {
            PreparedPayload::PortableBinary { path } => {
                assert_eq!(fs::read(path).unwrap(), b"tar-gz-bin");
            }
            other => panic!("expected tarball portable payload, got {other:?}"),
        }

        let empty_url = serve_update_payload(
            &mut mgr,
            "/empty.bin",
            "200 OK",
            "application/octet-stream",
            vec![],
        );
        let err = mgr.prepare_update("99.0.6", &empty_url).unwrap_err();
        assert!(err.contains("Downloaded payload is empty"));
    }

    #[test]
    fn cancel_update_stops_a_stalled_asset_transfer() {
        let temp = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let asset_url = format!("http://{}/update.bin", listener.local_addr().unwrap());
        let (cancel, cancelled) = tokio::sync::watch::channel(false);
        let (received, wait_for_chunk) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut buffer = [0u8; 2048];
            assert!(stream.read(&mut buffer).unwrap() > 0);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nab")
                .unwrap();
            wait_for_chunk.recv().unwrap();
            cancel.send_replace(true);
            assert_eq!(
                stream.read(&mut buffer).unwrap(),
                0,
                "transfer must close the connection"
            );
        });
        let mgr = UpdateManager::new()
            .with_updates_dir(temp.path().to_path_buf())
            .with_api_base_url(serve_payload_metadata(&asset_url, b"abcd"));
        let error = {
            let mut received = Some(received);
            mgr.prepare_update_cancellable(
                "99.0.0",
                &asset_url,
                &mut |downloaded, _| {
                    if downloaded > 0 {
                        received.take().unwrap().send(()).unwrap();
                    }
                },
                Some(cancelled),
            )
            .unwrap_err()
        };
        server.join().unwrap();
        assert_eq!(error, "Update download cancelled");
        assert_eq!(
            fs::read_dir(temp.path().join("v99.0.0")).unwrap().count(),
            0
        );
    }

    // SPEC-2041 Phase 19 (T-125 / FR-054): progress callback fires monotonically
    // and reports a final completion tick that matches Content-Length.
    #[test]
    fn prepare_update_with_progress_invokes_callback_monotonically() {
        let temp = tempfile::tempdir().unwrap();
        let mut mgr = UpdateManager::new()
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));

        // Build a tiny tarball so prepare_update finishes the extract step too,
        // proving progress fired across the whole download.
        let archive_path = temp.path().join("payload.tar.gz");
        {
            let archive_file = fs::File::create(&archive_path).unwrap();
            let encoder =
                flate2::write::GzEncoder::new(archive_file, flate2::Compression::default());
            let mut archive = tar::Builder::new(encoder);
            let binary_name = Platform::detect().binary_name();
            let daemon_name = companion_binary_name(&binary_name);
            let bytes = b"progress-bin";
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            archive
                .append_data(&mut header, format!("nested/{binary_name}"), &bytes[..])
                .unwrap();
            let daemon_bytes = b"progress-daemon";
            let mut daemon_header = tar::Header::new_gnu();
            daemon_header.set_size(daemon_bytes.len() as u64);
            daemon_header.set_mode(0o755);
            daemon_header.set_cksum();
            archive
                .append_data(
                    &mut daemon_header,
                    format!("nested/{daemon_name}"),
                    &daemon_bytes[..],
                )
                .unwrap();
            archive.into_inner().unwrap().finish().unwrap();
        }

        let body = fs::read(&archive_path).unwrap();
        let expected_len = body.len() as u64;
        let tarball_url = serve_update_payload(
            &mut mgr,
            "/progress.tar.gz",
            "200 OK",
            "application/gzip",
            body,
        );

        let mut ticks: Vec<(u64, Option<u64>)> = Vec::new();
        mgr.prepare_update_with_progress("99.0.7", &tarball_url, &mut |downloaded, total| {
            ticks.push((downloaded, total));
        })
        .expect("progress prepare");

        assert!(
            !ticks.is_empty(),
            "progress callback must fire at least once"
        );

        // Each tick reports the same `total` (Some(content_length)).
        for (_, total) in &ticks {
            assert_eq!(*total, Some(expected_len));
        }

        // Downloaded counter is monotonic non-decreasing.
        for window in ticks.windows(2) {
            assert!(
                window[1].0 >= window[0].0,
                "progress downloaded counter must not regress: {ticks:?}",
            );
        }

        // Final tick lands at Content-Length (FR-054).
        let last = ticks.last().unwrap();
        assert_eq!(last.0, expected_len);
        assert_eq!(last.1, Some(expected_len));
    }

    #[test]
    fn install_latest_docker_linux_bundle_downloads_release_tarball_to_cache_paths() {
        let temp = tempfile::tempdir().unwrap();
        let body = tar_gz_bundle_body(b"docker-gwt", b"docker-gwtd");
        let digest = Sha256::digest(&body);
        let tarball_url = serve_once(
            "/downloads/gwt-linux-x86_64.tar.gz",
            "200 OK",
            "application/gzip",
            body,
        );
        let release_body = format!(
            r#"{{
  "tag_name": "v99.1.0",
  "html_url": "https://github.com/akiojin/gwt/releases/tag/v99.1.0",
  "assets": [
    {{
      "name": "gwt-linux-x86_64.tar.gz",
      "browser_download_url": "{tarball_url}",
      "digest": "sha256:{digest:x}"
    }}
  ]
}}"#
        );
        let base_url = serve_once("/", "200 OK", "application/json", release_body.into_bytes());
        let mgr = UpdateManager::new()
            .with_api_base_url(base_url)
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));
        let target_gwt = temp.path().join(".gwt").join("bin").join("gwt-linux");
        let target_gwtd = temp.path().join(".gwt").join("bin").join("gwtd-linux");

        let installed = mgr
            .install_latest_docker_linux_bundle("x86_64", &target_gwt, &target_gwtd)
            .expect("install docker bundle");

        assert_eq!(installed.version, "99.1.0");
        assert_eq!(installed.gwt_path, target_gwt);
        assert_eq!(installed.gwtd_path, target_gwtd);
        assert_eq!(fs::read(&installed.gwt_path).unwrap(), b"docker-gwt");
        assert_eq!(fs::read(&installed.gwtd_path).unwrap(), b"docker-gwtd");
    }

    #[test]
    fn install_latest_docker_linux_bundle_uses_requested_arch_asset() {
        let temp = tempfile::tempdir().unwrap();
        let x64_url = serve_once(
            "/downloads/gwt-linux-x86_64.tar.gz",
            "200 OK",
            "application/gzip",
            tar_gz_bundle_body(b"x64-gwt", b"x64-gwtd"),
        );
        let arm64_body = tar_gz_bundle_body(b"arm64-gwt", b"arm64-gwtd");
        let arm64_digest = Sha256::digest(&arm64_body);
        let arm64_url = serve_once(
            "/downloads/gwt-linux-aarch64.tar.gz",
            "200 OK",
            "application/gzip",
            arm64_body,
        );
        let release_body = format!(
            r#"{{
  "tag_name": "v99.1.1",
  "html_url": "https://github.com/akiojin/gwt/releases/tag/v99.1.1",
  "assets": [
    {{
      "name": "gwt-linux-x86_64.tar.gz",
      "browser_download_url": "{x64_url}"
    }},
    {{
      "name": "gwt-linux-aarch64.tar.gz",
      "browser_download_url": "{arm64_url}",
      "digest": "sha256:{arm64_digest:x}"
    }}
  ]
}}"#
        );
        let base_url = serve_once("/", "200 OK", "application/json", release_body.into_bytes());
        let mgr = UpdateManager::new()
            .with_api_base_url(base_url)
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));
        let target_gwt = temp.path().join(".gwt").join("bin").join("gwt-linux");
        let target_gwtd = temp.path().join(".gwt").join("bin").join("gwtd-linux");

        let installed = mgr
            .install_latest_docker_linux_bundle("aarch64", &target_gwt, &target_gwtd)
            .expect("install docker bundle for aarch64");

        assert_eq!(installed.version, "99.1.1");
        assert_eq!(fs::read(&installed.gwt_path).unwrap(), b"arm64-gwt");
        assert_eq!(fs::read(&installed.gwtd_path).unwrap(), b"arm64-gwtd");
    }

    #[test]
    fn app_bundle_helpers_find_matching_paths() {
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("GWT.app");
        let macos_dir = bundle.join("Contents").join("MacOS");
        fs::create_dir_all(&macos_dir).unwrap();
        let bundle_exe = macos_dir.join("gwt");
        fs::write(&bundle_exe, b"bin").unwrap();

        let target = Path::new("/usr/local/bin/gwt");
        assert_eq!(
            app_bundle_from_executable(&bundle_exe),
            Some(bundle.clone())
        );
        assert_eq!(
            app_bundle_executable_path(&bundle, target),
            Some(bundle_exe)
        );
        assert_eq!(
            find_matching_app_bundle(temp.path(), target),
            Some(bundle.clone())
        );
        #[cfg(target_os = "macos")]
        assert_eq!(find_first_app_bundle(temp.path()).unwrap(), Some(bundle));
        assert_eq!(sh_single_quote("it's ready"), "'it'\\''s ready'");
    }

    #[test]
    fn app_bundle_helpers_cover_preferred_and_fallback_paths() {
        let temp = tempfile::tempdir().unwrap();
        let apps = temp.path().join("Applications");
        let preferred_dir = apps.join("Preferred.app").join("Contents").join("MacOS");
        fs::create_dir_all(&preferred_dir).unwrap();
        fs::write(preferred_dir.join("gwt"), b"preferred").unwrap();

        let fallback_dir = apps.join("Fallback.app").join("Contents").join("MacOS");
        fs::create_dir_all(&fallback_dir).unwrap();
        fs::write(fallback_dir.join("alt-gwt"), b"fallback").unwrap();

        assert_eq!(
            app_bundle_executable_path(&apps.join("Fallback.app"), Path::new("/usr/local/bin/gwt")),
            Some(fallback_dir.join("alt-gwt"))
        );
        assert_eq!(
            resolve_macos_restart_executable(
                &apps,
                Path::new("/usr/local/bin/gwt"),
                Some(std::ffi::OsStr::new("Preferred.app")),
            ),
            preferred_dir.join("gwt")
        );
        assert_eq!(
            find_matching_app_bundle(&apps, Path::new("/usr/local/bin/missing")),
            None
        );
    }

    #[test]
    fn replace_executables_with_retry_validates_source_and_swaps_files() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp
            .path()
            .join("bin")
            .join(if cfg!(windows) { "gwt.exe" } else { "gwt" });
        let source = temp
            .path()
            .join(if cfg!(windows) { "new.exe" } else { "new" });

        let missing_err = replace_executables_with_retry(&[(&target, &source)]).unwrap_err();
        assert!(missing_err.contains("Source missing"));

        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, b"old").unwrap();
        fs::write(&source, b"new-binary").unwrap();
        replace_executables_with_retry(&[(&target, &source)]).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new-binary");

        let empty = temp
            .path()
            .join(if cfg!(windows) { "empty.exe" } else { "empty" });
        fs::write(&empty, b"").unwrap();
        let empty_err = replace_executables_with_retry(&[(&target, &empty)]).unwrap_err();
        assert!(empty_err.contains("Source executable is empty"));
    }

    #[test]
    fn replace_paths_rolls_back_when_new_executable_cannot_be_moved() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp
            .path()
            .join(if cfg!(windows) { "gwt.exe" } else { "gwt" });
        let backup = temp.path().join(if cfg!(windows) {
            "gwt.exe.old"
        } else {
            "gwt.old"
        });
        let missing_tmp = temp.path().join(if cfg!(windows) {
            "missing.exe"
        } else {
            "missing"
        });

        fs::write(&target, b"original").unwrap();
        let err = replace_paths(&target, &backup, &missing_tmp).unwrap_err();
        assert!(!err.to_string().is_empty());
        assert_eq!(fs::read(&target).unwrap(), b"original");
        assert!(!backup.exists());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_installer_helpers_cover_timeout_and_platform_errors() {
        let _guard = ENV_MUTEX
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let args_path = temp.path().join("restart").join("args.json");
        let mgr = UpdateManager::new()
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));
        mgr.write_restart_args_file(&args_path, vec!["--version".to_string()])
            .expect("write restart args");

        let executor = SystemProcessExecutor;
        assert!(is_process_running(std::process::id(), &executor));
        assert!(!is_process_running(999_999, &executor));

        let timeout_err =
            wait_for_pid_exit(std::process::id(), StdDuration::from_millis(1), &executor)
                .unwrap_err();
        assert!(timeout_err.contains("Timed out waiting for process"));
        assert!(wait_for_pid_exit(999_999, StdDuration::from_millis(1), &executor).is_ok());

        let mac_pkg_err = internal_run_installer(
            999_999,
            Path::new("gwt.exe"),
            Path::new("installer.pkg"),
            InstallerKind::MacPkg,
            &args_path,
        )
        .unwrap_err();
        assert!(mac_pkg_err.contains("mac_pkg installer can only run on macOS"));

        let mac_dmg_err = internal_run_installer(
            999_999,
            Path::new("gwt.exe"),
            Path::new("installer.dmg"),
            InstallerKind::MacDmg,
            &args_path,
        )
        .unwrap_err();
        assert!(mac_dmg_err.contains("mac_dmg installer can only run on macOS"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pending_manifest_lock_releases_while_an_inherited_descriptor_remains_open() {
        let dir = tempfile::tempdir().unwrap();
        let lock = pending_update_manifest_lock(dir.path()).unwrap();
        // dup and fork share the same open file description. Retaining a
        // clone models a parallel test's child before CLOEXEC closes its fd.
        let inherited = lock.file.try_clone().unwrap();
        assert!(pending_update_manifest_lock(dir.path()).is_err());
        drop(lock);
        let reacquired = pending_update_manifest_lock(dir.path());
        drop(inherited);
        assert!(
            reacquired.is_ok(),
            "a completed mutation must release its lock despite an inherited fd: {:?}",
            reacquired.err(),
        );
    }

    #[test]
    fn issue_5343_pending_origin_roundtrip_and_legacy_manual() {
        let legacy = serde_json::json!({
            "version": "9.200.0",
            "asset_url": "https://example.invalid/update",
            "payload": {"PortableBinary": {"path": "prepared-binary"}},
            "downloaded_at": "2026-10-13T00:00:00Z"
        });
        let manual: PendingUpdateManifest = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(
            serde_json::to_value(manual).unwrap()["origin"],
            "manual_later"
        );
        let mut automatic = legacy;
        automatic["origin"] = serde_json::json!("automatic");
        let automatic: PendingUpdateManifest = serde_json::from_value(automatic).unwrap();
        assert_eq!(
            serde_json::to_value(automatic).unwrap()["origin"],
            "automatic"
        );
    }

    #[test]
    fn issue_5343_pending_origin_and_auto_apply_matrix() {
        let mut manifest: PendingUpdateManifest = serde_json::from_value(serde_json::json!({
            "version":"999.0.0", "asset_url":"https://example.invalid/update",
            "payload":{"PortableBinary":{"path":"prepared-binary"}}, "downloaded_at":"today"
        }))
        .unwrap();
        for (origin, enabled, expected) in [
            (PendingUpdateOrigin::ManualLater, false, true),
            (PendingUpdateOrigin::ManualLater, true, true),
            (PendingUpdateOrigin::Automatic, false, false),
            (PendingUpdateOrigin::Automatic, true, true),
        ] {
            manifest.origin = origin;
            assert_eq!(manifest.permits_startup_apply(enabled, false), expected);
            manifest.auto_apply_deferred = true;
            assert!(!manifest.permits_startup_apply(enabled, false));
            manifest.auto_apply_deferred = false;
        }
    }

    // SPEC-2041 Phase 19 (T-126): pending-update manifest round trip.
    #[test]
    fn pending_manifest_persist_load_clear_round_trip() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Write a fake payload so load_pending_update_manifest's existence
        // check passes.
        let payload_path = dir.path().join("v9.26.0").join("gwt");
        fs::create_dir_all(payload_path.parent().unwrap()).unwrap();
        fs::write(&payload_path, b"#!/bin/sh\nexit 0\n").unwrap();

        let manifest = PendingUpdateManifest {
            version: "9.26.0".to_string(),
            asset_url: "https://example.invalid/v9.26.0/gwt-macos-arm64.tar.gz".to_string(),
            payload: PreparedPayload::PortableBinary {
                path: payload_path.clone(),
            },
            downloaded_at: "2026-05-10T13:00:00Z".to_string(),
            origin: PendingUpdateOrigin::ManualLater,
            auto_apply_deferred: false,
            target_exe: None,
        };

        // Persist + load returns the same manifest.
        persist_pending_update_manifest_in(dir.path(), &manifest).expect("persist");
        let loaded = load_pending_update_manifest_in(dir.path()).expect("load");
        assert_eq!(loaded, manifest);

        // Clear removes it; subsequent loads return None.
        clear_pending_update_manifest_in(dir.path()).expect("clear");
        assert!(load_pending_update_manifest_in(dir.path()).is_none());

        // Clear is idempotent on missing manifest.
        clear_pending_update_manifest_in(dir.path()).expect("clear-idempotent");
    }

    #[test]
    fn issue_5646_explicit_wait_rearms_only_the_requested_staged_update() {
        let dir = tempfile::tempdir().unwrap();
        let payload = dir.path().join("payload");
        fs::write(&payload, "prepared").unwrap();
        let manifest = PendingUpdateManifest {
            version: "9.200.0".into(),
            asset_url: "https://example.invalid/update".into(),
            payload: PreparedPayload::PortableBinary { path: payload },
            downloaded_at: "2026-10-16T00:00:00Z".into(),
            origin: PendingUpdateOrigin::ManualLater,
            auto_apply_deferred: true,
            target_exe: None,
        };
        persist_pending_update_manifest_in(dir.path(), &manifest).unwrap();
        assert!(resume_pending_update_in(dir.path(), "other-version").is_err());
        let lock = pending_update_manifest_lock(dir.path()).unwrap();
        assert!(resume_pending_update_in(dir.path(), &manifest.version).is_err());
        drop(lock);
        assert_eq!(
            load_pending_update_manifest_in(dir.path()).unwrap(),
            manifest
        );
        let resumed = resume_pending_update_in(dir.path(), &manifest.version).unwrap();
        assert!(!resumed.auto_apply_deferred);
        assert_eq!(resumed.origin, PendingUpdateOrigin::ManualLater);
        assert_eq!(
            load_pending_update_manifest_in(dir.path()).unwrap(),
            resumed
        );
    }

    #[test]
    fn pending_manifest_staging_waits_for_writer_while_defer_and_clear_refuse() {
        let dir = tempfile::tempdir().unwrap();
        let payload_path = dir.path().join("prepared-binary");
        fs::write(&payload_path, "prepared payload").unwrap();
        let manifest = PendingUpdateManifest {
            version: "9.200.0".into(),
            asset_url: "https://example.invalid/update".into(),
            payload: PreparedPayload::PortableBinary { path: payload_path },
            downloaded_at: "2026-10-01T00:00:00Z".into(),
            origin: PendingUpdateOrigin::ManualLater,
            auto_apply_deferred: false,
            target_exe: None,
        };
        persist_pending_update_manifest_in(dir.path(), &manifest).unwrap();
        let before = fs::read(dir.path().join("manifest.json")).unwrap();
        let lock = pending_update_manifest_lock(dir.path()).unwrap();
        let replacement = manifest.clone();
        assert!(defer_pending_update_in(dir.path(), "9.200.0").is_err());
        assert!(clear_pending_update_manifest_in(dir.path()).is_err());
        assert_eq!(fs::read(dir.path().join("manifest.json")).unwrap(), before);
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (finished_tx, finished_rx) = std::sync::mpsc::channel();
        let staging_dir = dir.path().to_path_buf();
        let staging = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            finished_tx
                .send(persist_pending_update_manifest_in(
                    &staging_dir,
                    &replacement,
                ))
                .unwrap();
        });
        started_rx.recv().unwrap();
        // A thread blocked in the kernel file lock raises no event, so silence
        // is the only observation. Load can only delay the stager, which keeps
        // the silence, so this second cannot fail a correct implementation.
        assert!(matches!(
            // test-hygiene: allow-wall-clock-deadline Observation window for a blocked kernel lock wait; host load lengthens the silence and cannot break it.
            finished_rx.recv_timeout(std::time::Duration::from_secs(1)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ));
        let mut deferred = manifest.clone();
        deferred.auto_apply_deferred = true;
        write_pending_update_manifest_in(dir.path(), &deferred).unwrap();
        drop(lock);
        finished_rx
            .recv()
            .unwrap()
            .expect("staging resumes after the writer releases its lock");
        staging.join().unwrap();
        assert_eq!(
            load_pending_update_manifest_in(dir.path()).unwrap(),
            deferred,
            "a waiting same-version stage must preserve the completed defer"
        );
        persist_pending_update_manifest_in(dir.path(), &manifest).unwrap();
        assert_eq!(
            load_pending_update_manifest_in(dir.path()).unwrap(),
            deferred
        );

        let mut replacement = manifest;
        replacement.version = "9.201.0".into();
        persist_pending_update_manifest_in(dir.path(), &replacement).unwrap();
        assert_eq!(
            load_pending_update_manifest_in(dir.path()).unwrap(),
            replacement
        );
        replacement.version = "9.202.0".into();
        replacement.auto_apply_deferred = true;
        persist_pending_update_manifest_in(dir.path(), &replacement).unwrap();
        assert_eq!(
            load_pending_update_manifest_in(dir.path()).unwrap(),
            replacement
        );
    }

    #[test]
    fn pending_manifest_conditional_clear_preserves_a_newly_deferred_version() {
        let dir = tempfile::tempdir().unwrap();
        let payload = dir.path().join("prepared-binary");
        fs::write(&payload, "prepared payload").unwrap();
        let stale = PendingUpdateManifest {
            version: "9.200.0".into(),
            asset_url: "https://example.invalid/update".into(),
            payload: PreparedPayload::PortableBinary {
                path: payload.clone(),
            },
            downloaded_at: "2026-10-01T00:00:00Z".into(),
            origin: PendingUpdateOrigin::ManualLater,
            auto_apply_deferred: false,
            target_exe: None,
        };
        persist_pending_update_manifest_in(dir.path(), &stale).unwrap();
        let snapshot = load_pending_update_manifest_in(dir.path()).unwrap();
        let mut replacement = stale;
        replacement.version = "9.201.0".into();
        persist_pending_update_manifest_in(dir.path(), &replacement).unwrap();
        let deferred = defer_pending_update_in(dir.path(), "9.201.0").unwrap();
        let before = fs::read(dir.path().join("manifest.json")).unwrap();
        assert!(!clear_pending_update_manifest_if_unchanged_in(dir.path(), &snapshot).unwrap());
        assert_eq!(fs::read(dir.path().join("manifest.json")).unwrap(), before);
        assert_eq!(fs::read_to_string(payload).unwrap(), "prepared payload");
        assert!(clear_pending_update_manifest_if_unchanged_in(dir.path(), &deferred).unwrap());
        assert!(load_pending_update_manifest_in(dir.path()).is_none());
    }

    #[test]
    fn pending_manifest_load_returns_none_when_payload_missing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing_payload = dir.path().join("missing").join("gwt");
        let manifest = PendingUpdateManifest {
            version: "9.26.0".to_string(),
            asset_url: "https://example.invalid/asset.tar.gz".to_string(),
            payload: PreparedPayload::PortableBinary {
                path: missing_payload,
            },
            downloaded_at: "2026-05-10T13:00:00Z".to_string(),
            origin: PendingUpdateOrigin::ManualLater,
            auto_apply_deferred: false,
            target_exe: None,
        };
        persist_pending_update_manifest_in(dir.path(), &manifest).expect("persist");
        // Stale manifest (payload not on disk) is treated as absent so the
        // bootstrap path doesn't loop forever on a missing file.
        assert!(load_pending_update_manifest_in(dir.path()).is_none());
    }

    #[test]
    fn pending_manifest_load_returns_none_when_file_malformed() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("manifest.json"), b"{not json").unwrap();
        assert!(load_pending_update_manifest_in(dir.path()).is_none());
    }

    // SPEC #2780 v2 Amendment (FR-011): fetch_release_by_tag hits the
    // tag-specific endpoint and returns the parsed release payload.
    #[test]
    fn fetch_release_by_tag_returns_release_for_known_tag() {
        let temp = tempfile::tempdir().unwrap();
        let release_body = r#"{
  "tag_name": "v9.36.0",
  "html_url": "https://github.com/akiojin/gwt/releases/tag/v9.36.0",
  "assets": [
    {
      "name": "gwt-windows-x86_64.zip",
      "browser_download_url": "https://example.invalid/v9.36.0/gwt-windows-x86_64.zip"
    }
  ]
}"#
        .as_bytes()
        .to_vec();
        let base_url = serve_once("/", "200 OK", "application/json", release_body);
        let mgr = UpdateManager::new()
            .with_api_base_url(base_url)
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));

        let release = mgr
            .fetch_release_by_tag("9.36.0")
            .expect("fetch_release_by_tag should succeed for known tag");
        assert_eq!(release.tag_name, "v9.36.0");
        assert_eq!(release.assets.len(), 1);
        assert_eq!(release.assets[0].name, "gwt-windows-x86_64.zip");
    }

    #[test]
    fn fetch_release_notes_entry_returns_sanitized_entry() {
        let temp = tempfile::tempdir().unwrap();
        let release_body = r###"{
  "tag_name": "v9.62.0",
  "html_url": "https://github.com/akiojin/gwt/releases/tag/v9.62.0",
  "body": "## [9.62.0] - 2026-06-20\n\n### Miscellaneous Tasks\n\n- **work:** Merge origin/develop into develop\n- **release:** Publish v9.62.0\n\n### Bug Fixes\n\n- Show latest release notes in older binaries",
  "assets": []
}"###
        .as_bytes()
        .to_vec();
        let base_url = serve_once("/", "200 OK", "application/json", release_body);
        let mgr = UpdateManager::new()
            .with_api_base_url(base_url)
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));

        let entry = mgr
            .fetch_release_notes_entry("v9.62.0")
            .expect("release body fetch should succeed")
            .expect("release body should parse into an entry");

        assert_eq!(entry.version, "9.62.0");
        assert_eq!(entry.date, "2026-06-20");
        let items: Vec<&str> = entry
            .sections
            .iter()
            .flat_map(|section| section.items.iter().map(String::as_str))
            .collect();
        assert_eq!(
            items,
            vec![
                "**release:** Publish v9.62.0",
                "Show latest release notes in older binaries"
            ]
        );
    }

    #[test]
    fn fetch_release_by_tag_returns_error_for_404() {
        let temp = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(temp.path());
        let base_url = serve_once(
            "/",
            "404 Not Found",
            "application/json",
            b"{\"message\":\"Not Found\"}".to_vec(),
        );
        let mgr = UpdateManager::new()
            .with_api_base_url(base_url)
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));

        let err = mgr
            .fetch_release_by_tag("0.0.999")
            .expect_err("404 must surface as error");
        assert!(
            err.to_lowercase().contains("status") || err.to_lowercase().contains("404"),
            "error message should mention HTTP status: {err}"
        );
    }

    // SPEC #2780 v2 Amendment (FR-012): resolve_state_for_version constructs
    // UpdateState::Available for an arbitrary release tag (including
    // downgrade targets — latest may be < current).
    #[test]
    fn resolve_state_for_version_returns_available_with_platform_asset() {
        let temp = tempfile::tempdir().unwrap();
        // Provide every platform's portable asset so the test passes on
        // whichever host we run on. choose_apply_plan will pick the matching
        // one via Platform::detect().
        let release_body = r#"{
  "tag_name": "v7.0.0",
  "html_url": "https://github.com/akiojin/gwt/releases/tag/v7.0.0",
  "assets": [
    {"name": "gwt-windows-x86_64.zip", "browser_download_url": "https://example.invalid/v7.0.0/gwt-windows-x86_64.zip"},
    {"name": "gwt-windows-aarch64.zip", "browser_download_url": "https://example.invalid/v7.0.0/gwt-windows-aarch64.zip"},
    {"name": "gwt-macos-x86_64.tar.gz", "browser_download_url": "https://example.invalid/v7.0.0/gwt-macos-x86_64.tar.gz"},
    {"name": "gwt-macos-aarch64.tar.gz", "browser_download_url": "https://example.invalid/v7.0.0/gwt-macos-aarch64.tar.gz"},
    {"name": "gwt-macos-universal.dmg", "browser_download_url": "https://example.invalid/v7.0.0/gwt-macos-universal.dmg"},
    {"name": "gwt-linux-x86_64.tar.gz", "browser_download_url": "https://example.invalid/v7.0.0/gwt-linux-x86_64.tar.gz"},
    {"name": "gwt-linux-aarch64.tar.gz", "browser_download_url": "https://example.invalid/v7.0.0/gwt-linux-aarch64.tar.gz"}
  ]
}"#
        .as_bytes()
        .to_vec();
        let base_url = serve_once("/", "200 OK", "application/json", release_body);
        let mgr = UpdateManager::new()
            .with_api_base_url(base_url)
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));

        let state = mgr
            .resolve_state_for_version("7.0.0", None)
            .expect("resolve_state_for_version should succeed");

        match state {
            UpdateState::Available {
                latest,
                release_url,
                asset_url,
                ..
            } => {
                assert_eq!(
                    latest, "7.0.0",
                    "`latest` field must carry the requested version (downgrade-friendly semantics)"
                );
                assert_eq!(
                    release_url,
                    "https://github.com/akiojin/gwt/releases/tag/v7.0.0"
                );
                let url = asset_url.expect("asset_url must be resolved for at least one platform");
                assert!(
                    url.contains("v7.0.0"),
                    "platform asset URL must reference v7.0.0 release path: {url}"
                );
            }
            other => panic!("expected UpdateState::Available, got {other:?}"),
        }
    }

    // Codex review on PR #2917: reject mismatched / unparseable tags rather
    // than falling back to the caller's input. `check()` already fails fast
    // on invalid release tags and `resolve_state_for_version` should match.
    #[test]
    fn resolve_state_for_version_rejects_unparseable_tag_name() {
        let temp = tempfile::tempdir().unwrap();
        let release_body = r#"{
  "tag_name": "totally-not-a-version",
  "html_url": "https://example.invalid/x",
  "assets": []
}"#
        .as_bytes()
        .to_vec();
        let base_url = serve_once("/", "200 OK", "application/json", release_body);
        let mgr = UpdateManager::new()
            .with_api_base_url(base_url)
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));

        let err = mgr
            .resolve_state_for_version("7.0.0", None)
            .expect_err("malformed tag must not be accepted");
        assert!(
            err.to_lowercase().contains("tag") || err.to_lowercase().contains("version"),
            "error should mention tag/version mismatch: {err}"
        );
    }

    #[test]
    fn resolve_state_for_version_rejects_mismatched_tag_name() {
        let temp = tempfile::tempdir().unwrap();
        // Requested v7.0.0 but server returns v8.0.0 — must reject so we
        // don't stage v8.0.0 under the user's chosen v7.0.0 label.
        let release_body = r#"{
  "tag_name": "v8.0.0",
  "html_url": "https://example.invalid/v8",
  "assets": [
    {"name": "gwt-windows-x86_64.zip", "browser_download_url": "https://example.invalid/v8/win.zip"}
  ]
}"#
        .as_bytes()
        .to_vec();
        let base_url = serve_once("/", "200 OK", "application/json", release_body);
        let mgr = UpdateManager::new()
            .with_api_base_url(base_url)
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));

        let err = mgr
            .resolve_state_for_version("7.0.0", None)
            .expect_err("tag mismatch must be rejected");
        assert!(
            err.to_lowercase().contains("tag") || err.to_lowercase().contains("mismatch"),
            "error should mention tag mismatch: {err}"
        );
    }

    #[test]
    fn resolve_state_for_version_returns_error_when_no_platform_asset() {
        let temp = tempfile::tempdir().unwrap();
        // Only a non-platform asset present; choose_apply_plan returns None.
        let release_body = r#"{
  "tag_name": "v6.0.0",
  "html_url": "https://github.com/akiojin/gwt/releases/tag/v6.0.0",
  "assets": [
    {"name": "checksums.txt", "browser_download_url": "https://example.invalid/v6.0.0/checksums.txt"}
  ]
}"#
        .as_bytes()
        .to_vec();
        let base_url = serve_once("/", "200 OK", "application/json", release_body);
        let mgr = UpdateManager::new()
            .with_api_base_url(base_url)
            .with_cache_path(temp.path().join("update-check.json"))
            .with_updates_dir(temp.path().join("updates"));

        let err = mgr
            .resolve_state_for_version("6.0.0", None)
            .expect_err("missing platform asset must surface as error");
        assert!(
            err.to_lowercase().contains("asset")
                || err.to_lowercase().contains("platform")
                || err.to_lowercase().contains("no applicable"),
            "error should mention the missing platform asset: {err}"
        );
    }

    #[test]
    fn pending_version_is_newer_compares_semver() {
        assert!(pending_version_is_newer("9.26.0", "9.25.0"));
        assert!(pending_version_is_newer("v9.26.0", "v9.25.0"));
        assert!(pending_version_is_newer("10.0.0", "9.99.99"));
        assert!(!pending_version_is_newer("9.25.0", "9.25.0"));
        assert!(!pending_version_is_newer("9.24.0", "9.25.0"));
        // Pre-release: 9.26.0-rc.1 is newer than 9.25.0 but older than 9.26.0.
        assert!(pending_version_is_newer("9.26.0-rc.1", "9.25.0"));
        assert!(!pending_version_is_newer("9.26.0-rc.1", "9.26.0"));
        // Malformed input (either side) refuses to authorize an apply
        // (CodeRabbit review on PR #2630).
        assert!(!pending_version_is_newer("abc", "9.25.0"));
        assert!(!pending_version_is_newer("9.26.0", "not-a-version"));
        assert!(!pending_version_is_newer("abc", "def"));
    }

    #[test]
    fn update_json_writers_reject_traversal_before_any_io() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("must-not-be-created");
        let destination = missing.join("../metadata");
        assert!(std::panic::catch_unwind(|| {
            let _ = write_json_atomically(&destination, "marker.json", &true, "fixture");
        })
        .is_err());
        assert!(std::panic::catch_unwind(|| {
            let _ = write_json_atomic(&destination.join("cache.json"), &true);
        })
        .is_err());
        assert!(std::panic::catch_unwind(|| {
            let _ = UpdateManager::new().write_restart_args_file_with_elevation(
                &destination.join("args.json"),
                Vec::new(),
                false,
            );
        })
        .is_err());
        assert!(!missing.exists());
        assert!(!dir.path().join("metadata").exists());
    }

    // Issue #4038 (AC-3): resume marker persist / load / clear round trip.
    fn sample_resume_marker() -> UpdateResumeMarker {
        UpdateResumeMarker {
            from_version: "9.30.0".to_string(),
            to_version: "9.31.0".to_string(),
            started_at: "2026-09-07T00:00:00Z".to_string(),
            restart_args: vec!["--no-tray".to_string()],
            projects: vec![UpdateResumeProject {
                hash: "99a8660247f5bc49".to_string(),
                update_drain: true,
            }],
            attempt: 1,
            helper_pid: None,
            target_exe: None,
            os_restart_required: false,
        }
    }

    #[test]
    fn update_resume_marker_round_trips_and_clears() {
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = sample_resume_marker();
        assert!(load_update_resume_marker_in(dir.path()).is_none());

        persist_update_resume_marker_in(dir.path(), &marker).expect("persist");
        assert_eq!(load_update_resume_marker_in(dir.path()), Some(marker));

        clear_update_resume_marker_in(dir.path()).expect("clear");
        assert!(load_update_resume_marker_in(dir.path()).is_none());
        clear_update_resume_marker_in(dir.path()).expect("clear is idempotent");
    }

    #[test]
    fn update_resume_marker_load_returns_none_when_malformed() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("marker.json"), b"{not json").unwrap();
        assert!(load_update_resume_marker_in(dir.path()).is_none());
    }

    /// The OS reuses process ids. A process that started long after the apply
    /// is not its helper, so it must not keep the marker unsettled for good.
    #[test]
    fn a_reused_helper_pid_does_not_keep_the_resume_marker_pending() {
        let resume_dir = tempfile::tempdir().unwrap();
        let updates_dir = tempfile::tempdir().unwrap();
        let settle = |started_at: UtcTimestamp| {
            let marker = UpdateResumeMarker {
                started_at: started_at.to_rfc3339(),
                helper_pid: Some(std::process::id()),
                ..sample_resume_marker()
            };
            persist_update_resume_marker_in(resume_dir.path(), &marker).unwrap();
            settle_update_resume_marker_in(
                resume_dir.path(),
                updates_dir.path(),
                &marker.to_version,
                UtcTimestamp::now(),
            )
        };

        assert!(settle(UtcTimestamp::now()).is_none(), "a live helper");
        let settled = settle(UtcTimestamp::now() - time::Duration::days(2))
            .expect("this process started long after the apply");
        assert_eq!(settled.outcome, UpdateResumeOutcome::Applied);
    }

    /// FR-108: after the installer asked for a restart of Windows, the old
    /// version is neither a failure nor offered again. The start after that
    /// restart settles it, one way or the other.
    #[test]
    fn an_install_that_waits_for_windows_settles_after_windows_restarted() {
        let home = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(home.path());
        let legacy = serde_json::to_value(sample_resume_marker()).unwrap();
        assert!(legacy.get("os_restart_required").is_none(), "as before");
        let now = UtcTimestamp::now();
        let marker = UpdateResumeMarker {
            started_at: now.to_rfc3339(),
            ..sample_resume_marker()
        };
        let exe = Path::new("C:/gwt/gwt.exe");
        persist_update_resume_marker(&marker).unwrap();
        assert_eq!(update_awaiting_os_restart(), None);
        record_os_restart_required(exe).unwrap();
        let waiting = update_awaiting_os_restart().expect("Windows has not restarted");
        assert_eq!(waiting.to_version, "9.31.0");
        assert!(update_awaits_restart(now), "no second apply meanwhile");
        for _ in 0..2 {
            assert_eq!(settle_update_resume_marker("9.30.0", now), None);
        }
        assert_eq!(load_update_apply_result(), None, "nothing failed");

        let settle = |started_at: &str, version: &str| {
            persist_update_resume_marker(&UpdateResumeMarker {
                started_at: started_at.into(),
                ..waiting.clone()
            })
            .unwrap();
            settle_update_resume_marker(version, now).map(|settled| settled.outcome)
        };
        // An apply from before the last start of this computer.
        let before = "2001-01-01T00:00:00Z";
        assert_eq!(settle(before, "9.31.0"), Some(UpdateResumeOutcome::Applied));
        assert_eq!(
            settle(before, "9.30.0"),
            Some(UpdateResumeOutcome::VersionMismatch {
                observed_version: "9.30.0".into()
            })
        );
        assert_eq!(update_awaiting_os_restart(), None);

        // The marker of another install is not this installer's to change.
        persist_update_resume_marker(&UpdateResumeMarker {
            target_exe: Some("C:/other/gwt.exe".into()),
            ..marker
        })
        .unwrap();
        record_os_restart_required(exe).unwrap();
        assert!(!load_update_resume_marker().unwrap().os_restart_required);
    }

    // Issue #4038 (AC-4): a marker whose `to_version` matches the running
    // binary settles as success, records the result, and is removed. A second
    // settle is a no-op (idempotent).
    #[test]
    fn settle_update_resume_marker_records_success_and_clears_marker() {
        let resume_dir = tempfile::tempdir().expect("resume dir");
        let updates_dir = tempfile::tempdir().expect("updates dir");
        persist_update_resume_marker_in(resume_dir.path(), &sample_resume_marker())
            .expect("persist");
        let now = "2026-09-07T01:00:00Z".parse::<UtcTimestamp>().unwrap();

        let settlement =
            settle_update_resume_marker_in(resume_dir.path(), updates_dir.path(), "v9.31.0", now)
                .expect("marker present");
        assert_eq!(settlement.outcome, UpdateResumeOutcome::Applied);
        assert_eq!(settlement.marker, sample_resume_marker());
        assert!(
            load_update_resume_marker_in(resume_dir.path()).is_none(),
            "a successful settle removes the marker"
        );
        let result = load_update_apply_result_in(updates_dir.path()).expect("apply result");
        assert_eq!(result.outcome, UpdateApplyOutcome::Success);
        assert_eq!(result.from_version, "9.30.0");
        assert_eq!(result.to_version, "9.31.0");
        assert_eq!(result.observed_version, "9.31.0");
        assert_eq!(result.attempt, 1);
        assert_eq!(result.recorded_at, now.to_rfc3339());

        assert!(
            settle_update_resume_marker_in(
                resume_dir.path(),
                updates_dir.path(),
                "9.31.0",
                now + time::Duration::minutes(1),
            )
            .is_none(),
            "settling twice must not re-apply side effects"
        );
        assert_eq!(
            load_update_apply_result_in(updates_dir.path()).expect("apply result"),
            result,
            "the recorded result must survive the second bootstrap unchanged"
        );
    }

    // Issue #6757: a failed attempt is terminal, with its diagnostic retained.
    #[test]
    fn settle_update_resume_marker_records_failure_and_consumes_marker_on_mismatch() {
        let resume_dir = tempfile::tempdir().expect("resume dir");
        let updates_dir = tempfile::tempdir().expect("updates dir");
        persist_update_resume_marker_in(resume_dir.path(), &sample_resume_marker())
            .expect("persist");
        let now = "2026-09-07T01:00:00Z".parse::<UtcTimestamp>().unwrap();

        let settlement =
            settle_update_resume_marker_in(resume_dir.path(), updates_dir.path(), "9.30.0", now)
                .expect("marker present");
        assert_eq!(
            settlement.outcome,
            UpdateResumeOutcome::VersionMismatch {
                observed_version: "9.30.0".to_string()
            }
        );
        assert!(load_update_resume_marker_in(resume_dir.path()).is_none());
        let result = load_update_apply_result_in(updates_dir.path()).expect("apply result");
        assert_eq!(result.outcome, UpdateApplyOutcome::Failure);
        assert_eq!(result.observed_version, "9.30.0");
        assert_eq!(result.attempt, 1);
        assert!(
            result
                .message
                .as_deref()
                .unwrap_or_default()
                .contains("9.31.0"),
            "failure message names the expected version: {result:?}"
        );
    }

    #[test]
    fn issue_6757_mismatch_discards_pending_and_does_not_reoffer_failed_release() {
        let home = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(home.path());
        let updates = crate::paths::gwt_updates_dir();
        let payload = updates.join("v999.0.0").join("gwt");
        fs::create_dir_all(payload.parent().unwrap()).unwrap();
        fs::write(&payload, "prepared").unwrap();
        let manifest = PendingUpdateManifest {
            version: "999.0.0".into(),
            asset_url: "https://example.invalid/gwt.zip".into(),
            payload: PreparedPayload::PortableBinary {
                path: payload.clone(),
            },
            downloaded_at: UtcTimestamp::now().to_rfc3339(),
            origin: PendingUpdateOrigin::Automatic,
            auto_apply_deferred: false,
            target_exe: None,
        };
        persist_pending_update_manifest(&manifest).unwrap();
        let marker = UpdateResumeMarker {
            to_version: manifest.version.clone(),
            ..sample_resume_marker()
        };
        persist_update_resume_marker(&marker).unwrap();
        let now = UtcTimestamp::now();
        assert!(settle_cli_update_resume_marker(env!("CARGO_PKG_VERSION"), now).is_none());
        assert_eq!(load_update_resume_marker(), Some(marker));
        let result = settle_update_resume_marker(env!("CARGO_PKG_VERSION"), now).unwrap();
        assert!(matches!(
            result.outcome,
            UpdateResumeOutcome::VersionMismatch { .. }
        ));
        assert!(
            !pending_update_manifest_path().exists(),
            "failed pending must be removed"
        );
        assert!(!payload.exists(), "failed staged payload must be removed");
        assert!(settle_update_resume_marker(env!("CARGO_PKG_VERSION"), now).is_none());
        let manager = UpdateManager::new();
        let cache = UpdateCacheFile {
            checked_at: now,
            latest_version: Some(manifest.version.clone()),
            release_url: None,
            portable_asset_url: None,
            installer_asset_url: None,
            asset_url: Some(manifest.asset_url.clone()),
        };
        write_cache(manager.cache_path(), &cache).unwrap();
        assert!(matches!(manager.check(false), UpdateState::UpToDate { .. }));
        let newer = UpdateCacheFile {
            latest_version: Some("999.0.1".into()),
            ..cache
        };
        assert!(matches!(
            manager.state_from_cache(&newer, None),
            UpdateState::Available { .. }
        ));

        // Cleanup must consume a failed manifest even when the helper already
        // moved its payload, and must preserve a different staged release.
        fs::create_dir_all(payload.parent().unwrap()).unwrap();
        fs::write(&payload, "prepared again").unwrap();
        persist_pending_update_manifest(&manifest).unwrap();
        fs::remove_file(&payload).unwrap();
        discard_failed_pending_update(&manifest.version).unwrap();
        assert!(!pending_update_manifest_path().exists());
        let other_payload = updates.join("v999.0.1").join("gwt");
        fs::create_dir_all(other_payload.parent().unwrap()).unwrap();
        fs::write(&other_payload, "other release").unwrap();
        let replacement = PendingUpdateManifest {
            version: "999.0.1".into(),
            payload: PreparedPayload::PortableBinary {
                path: other_payload.clone(),
            },
            ..manifest
        };
        persist_pending_update_manifest(&replacement).unwrap();
        discard_failed_pending_update("999.0.0").unwrap();
        assert_eq!(load_pending_update_manifest(), Some(replacement));
        assert!(other_payload.exists());
    }

    // Issue #3906 AC-6: the elevation probe is a write test on the install
    // root — the bundle's parent on macOS, the executable's directory
    // elsewhere — so an administrator install falls back to the manual path.
    #[test]
    fn install_root_and_writability_probe_decide_elevation() {
        let temp = tempfile::tempdir().expect("tempdir");
        let exe = temp.path().join("Programs").join("GWT").join("gwt.exe");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        let root = install_root_for(&exe).expect("root");
        if cfg!(target_os = "macos") {
            let bundled = temp
                .path()
                .join("Applications")
                .join("GWT.app")
                .join("Contents")
                .join("MacOS")
                .join("gwt");
            assert_eq!(
                install_root_for(&bundled).expect("bundle root"),
                temp.path().join("Applications")
            );
        }
        assert_eq!(root, exe.parent().unwrap());
        assert!(dir_writable(&root));
        assert!(
            !dir_writable(&temp.path().join("missing")),
            "a directory that cannot take a file is not writable"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked = temp.path().join("locked");
            fs::create_dir_all(&locked).unwrap();
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
            let writable = dir_writable(&locked);
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
            // root ignores mode bits; everyone else is refused.
            assert_eq!(writable, unsafe { libc::geteuid() } == 0);
        }
    }

    /// Issue #8211: a gwt at another path shares `~/.gwt` with the one that is
    /// updating. Its launch must neither fail nor finish that update.
    #[test]
    fn another_install_neither_settles_nor_blocks_an_update() {
        let home = tempfile::tempdir().expect("home");
        let _home = crate::test_support::ScopedGwtHome::set(home.path());
        let started = UtcTimestamp::parse_rfc3339("2026-12-24T10:00:00Z").unwrap();
        let after = |seconds| UtcTimestamp::from_unix_seconds(started.timestamp() + seconds);
        let (soon, later) = (after(60).unwrap(), after(3_600).unwrap());
        let marker = UpdateResumeMarker {
            started_at: started.to_rfc3339(),
            target_exe: Some(home.path().join("Other.app/Contents/MacOS/gwt")),
            ..sample_resume_marker()
        };
        persist_update_resume_marker(&marker).unwrap();

        for version in ["9.30.0", "9.31.0"] {
            assert_eq!(settle_update_resume_marker(version, soon), None);
            assert_eq!(settle_cli_update_resume_marker(version, later), None);
        }
        assert_eq!(load_update_resume_marker(), Some(marker.clone()));
        assert_eq!(load_update_apply_result(), None);
        assert!(update_awaits_restart(soon));
        assert!(!update_awaits_restart(later), "nobody came back for it");

        // Even the requested version proves nothing about the other install.
        let settled = settle_update_resume_marker("9.31.0", later).expect("abandoned");
        assert_eq!(settled.outcome, UpdateResumeOutcome::Abandoned);
        assert_eq!(settled.marker.projects, marker.projects);
        assert_eq!(load_update_resume_marker(), None);
        assert_eq!(load_update_apply_result(), None);
    }

    #[test]
    fn an_update_of_this_install_records_its_owner() {
        let home = tempfile::tempdir().expect("home");
        let _home = crate::test_support::ScopedGwtHome::set(home.path());
        let now = UtcTimestamp::parse_rfc3339("2026-12-24T10:00:00Z").unwrap();
        let marker = UpdateResumeMarker {
            target_exe: update_resume_target(),
            ..sample_resume_marker()
        };
        assert_eq!(marker.target_exe, std::env::current_exe().ok());
        persist_update_resume_marker(&marker).unwrap();
        assert!(update_awaits_restart(now), "never abandoned by its owner");
        let settled = settle_update_resume_marker("9.30.0", now).expect("settled");
        assert!(matches!(
            settled.outcome,
            UpdateResumeOutcome::VersionMismatch { .. }
        ));
        assert_eq!(settled.result.target_exe, marker.target_exe);

        // `gwt` settles what the `gwtd` beside it started, and the reverse.
        let sibling = std::env::current_exe().unwrap().with_file_name("gwtd");
        persist_update_resume_marker(&UpdateResumeMarker {
            target_exe: Some(sibling),
            ..marker.clone()
        })
        .unwrap();
        assert!(settle_update_resume_marker("9.31.0", now).is_some());
        persist_update_apply_result(&settled.result).unwrap();
        assert_eq!(load_own_update_apply_result(), Some(settled.result.clone()));

        persist_update_apply_result(&UpdateApplyResult {
            target_exe: Some(home.path().join("Other.app/Contents/MacOS/gwt")),
            ..settled.result
        })
        .unwrap();
        assert_eq!(load_own_update_apply_result(), None);
        assert!(load_update_apply_result().is_some(), "still inspectable");
    }

    #[test]
    fn settle_update_resume_marker_returns_none_without_marker() {
        let resume_dir = tempfile::tempdir().expect("resume dir");
        let updates_dir = tempfile::tempdir().expect("updates dir");
        assert!(settle_update_resume_marker_in(
            resume_dir.path(),
            updates_dir.path(),
            "9.31.0",
            UtcTimestamp::now()
        )
        .is_none());
        assert!(load_update_apply_result_in(updates_dir.path()).is_none());
    }
}
