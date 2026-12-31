//! Top-level application settings backed by `~/.gwt/config.toml`.

use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    num::{NonZeroU16, NonZeroU64},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

use fs2::FileExt;
use serde::{Deserialize, Deserializer, Serialize};
use toml_edit::{value, DocumentMut, Item, Table, TableLike};
use tracing::{debug, error, info, warn};

use crate::{
    agent_config::AgentConfig,
    ai_settings::AISettings,
    atomic::write_atomic,
    board_config::BoardConfig,
    error::{ConfigError, Result},
    home::{assert_test_path, user_home},
    profile::ProfilesConfig,
    usage_config::UsageConfig,
    voice_config::VoiceConfig,
};

static UPDATE_LOCK: Mutex<()> = Mutex::new(());

/// Exclusive right to rewrite one config file, across threads and processes.
///
/// `~/.gwt/config.toml` has more than one writer: these settings, custom
/// agents, and backends. Each of them reads the whole file and writes it back,
/// so every one must hold this guard from the read to the write.
pub struct SettingsWriteGuard {
    target: PathBuf,
    _process: MutexGuard<'static, ()>,
    _file: File,
}

impl SettingsWriteGuard {
    /// Take the shared config lock. Do not call it again while holding one.
    pub fn acquire(path: &Path) -> Result<Self> {
        settings_write_guard(path)
    }

    /// The file to read and replace, with a user-managed symlink resolved.
    pub fn target(&self) -> &Path {
        &self.target
    }

    /// Store what changed between two readings of the whole file.
    ///
    /// `before` must be what this guard's target held. The text of everything
    /// that did not change stays, comments included.
    pub fn write_changes(&self, before: &toml::Table, after: &toml::Table) -> Result<()> {
        if before == after {
            return Ok(());
        }
        let existing = match std::fs::read_to_string(&self.target) {
            Ok(existing) => existing,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error.into()),
        };
        write_atomic(&self.target, &merged_text(&existing, before, after)?)
    }
}

fn settings_write_guard(path: &Path) -> Result<SettingsWriteGuard> {
    assert_test_path(path);
    #[cfg(test)]
    if matches!(
        UPDATE_LOCK.try_lock(),
        Err(std::sync::TryLockError::WouldBlock)
    ) {
        notify_update_lock_contention();
    }
    let process = UPDATE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let target = resolve_existing_settings_target(path)?;
    let lock_path = target.with_extension("settings.lock");
    assert_test_path(&target);
    assert_test_path(&lock_path);
    if let Some(parent) = lock_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)?;
    file.lock_exclusive()?;
    Ok(SettingsWriteGuard {
        target,
        _process: process,
        _file: file,
    })
}

#[cfg(test)]
thread_local! {
    /// Called once when this thread first finds the settings update lock held,
    /// so a test can wait for the contention itself instead of for elapsed time.
    static TEST_UPDATE_LOCK_CONTENTION: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn notify_update_lock_contention() {
    let observer = TEST_UPDATE_LOCK_CONTENTION.with(|observer| observer.borrow_mut().take());
    if let Some(observer) = observer {
        observer();
    }
}

/// Fixed workflows supported by the bounded policy writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkflowPolicyTarget {
    Release,
    WindowsDiagnostic,
}

impl WorkflowPolicyTarget {
    pub const fn filename(self) -> &'static str {
        match self {
            Self::Release => "prepare-release.yml",
            Self::WindowsDiagnostic => "windows-diagnostic.yml",
        }
    }

    fn validate_repository(self, repository: &str) -> Result<()> {
        validate_release_repository(repository)?;
        if self == Self::WindowsDiagnostic && repository != "akiojin/gwt" {
            return Err(ConfigError::ValidationError {
                reason: "Windows diagnostic workflow policy requires akiojin/gwt".into(),
            });
        }
        Ok(())
    }
}

/// Internal configuration bytes for the bounded workflow-policy executors.
/// Never serialize `content` into a user-facing diagnostic or audit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleasePolicySnapshot {
    pub content: String,
    pub allowed: bool,
}

fn validate_release_repository(repository: &str) -> Result<()> {
    let parts: Vec<_> = repository.split('/').collect();
    if parts.len() != 2
        || parts.iter().any(|part| {
            part.is_empty()
                || matches!(*part, "." | "..")
                || !part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        })
    {
        return Err(ConfigError::ValidationError {
            reason: "release policy requires an owner/repository identity".into(),
        });
    }
    Ok(())
}

fn deserialize_optional_nonzero_port<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<NonZeroU16>, D::Error>
where
    D: Deserializer<'de>,
{
    let port = Option::<u16>::deserialize(deserializer)?;
    Ok(port.and_then(NonZeroU16::new))
}

/// Embedded browser server settings persisted under `[server]`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// Last successfully bound implicit port. Zero normalizes to absent.
    #[serde(default, deserialize_with = "deserialize_optional_nonzero_port")]
    pub embedded_port: Option<NonZeroU16>,
}

/// Terminals the person opens (`[terminal]`). Agent launches never read this.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalConfig {
    /// Shell program for new terminals. None follows the login shell.
    pub shell: Option<String>,
}

/// Host-wide canonical verification capacity (`[verification]`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct VerificationConfig {
    /// None derives capacity from host CPU and memory. Zero is invalid.
    pub slots: Option<NonZeroU16>,
    /// Per-run disk growth budget in bytes, measured from a full matrix.
    pub disk_budget_bytes: Option<u64>,
}

/// How a project's owner process runs its seats and recovers their cleanup.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectOwnerConfig {
    /// None uses 30 seconds. Zero is invalid.
    pub reconciliation_timeout_secs: Option<NonZeroU64>,
    /// Own each new agent PTY in a separate seat host process (Issue #9051).
    /// Seats that already run keep the owner they were started with.
    pub seat_host: bool,
    /// Collect provider usage in the gwtd of the whole terminal instead of the
    /// gwt process (Issue #9051). Read when gwt starts.
    pub terminal_gwtd: bool,
    /// Keep a lane for each open project in the gwtd of the whole terminal and
    /// record what it reads (Issue #9051). Nothing uses the result yet. Read
    /// when gwt starts.
    pub project_lanes: bool,
}

/// Optional overrides for the built-in performance budgets.
///
/// `None` keeps the normative default owned by the performance domain. This
/// keeps configuration backward compatible while avoiding a second copy of
/// the default budget values in the settings crate.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PerfBudgetOverrides {
    /// Maximum UI interaction response time in milliseconds.
    pub ui_response_ms: Option<f64>,
    /// Maximum rendered-frame duration in milliseconds.
    pub frame_ms: Option<f64>,
    /// Maximum p95 duration for read-only gwtd operations in milliseconds.
    pub gwtd_read_p95_ms: Option<f64>,
    /// Maximum p95 duration for mutating gwtd operations in milliseconds.
    pub gwtd_mutation_p95_ms: Option<f64>,
}

/// Always-on performance collection settings persisted under `[perf]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PerfConfig {
    /// Global kill switch for performance collection.
    pub enabled: bool,
    /// Number of UTC daily log files retained. Zero disables cleanup.
    pub retention_days: u32,
    /// Maximum CPU percentage attributable to collection before sampling is reduced.
    pub self_budget_cpu_percent: f64,
    /// Optional overrides for the built-in normative budgets.
    pub budgets: PerfBudgetOverrides,
}

impl Default for PerfConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            retention_days: 30,
            self_budget_cpu_percent: 1.0,
            budgets: PerfBudgetOverrides::default(),
        }
    }
}

fn resolve_existing_settings_target(path: &Path) -> Result<PathBuf> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            std::fs::canonicalize(path).map_err(|error| ConfigError::WriteError {
                reason: format!(
                    "failed to resolve settings symlink {}: {error}",
                    path.display()
                ),
            })
        }
        Ok(_) => Ok(path.to_path_buf()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(path.to_path_buf()),
        Err(error) => Err(ConfigError::WriteError {
            reason: format!(
                "failed to inspect settings path {}: {error}",
                path.display()
            ),
        }),
    }
}

/// `existing` with the values that changed from `before` to `after`.
fn merged_text(existing: &str, before: &toml::Table, after: &toml::Table) -> Result<String> {
    let parse = |text: &str| {
        text.parse::<DocumentMut>()
            .map_err(|error| ConfigError::ParseError {
                reason: error.to_string(),
            })
    };
    let mut document = parse(existing)?;
    let rendered = toml::to_string_pretty(after).map_err(|e| ConfigError::WriteError {
        reason: format!("failed to serialize settings: {e}"),
    })?;
    merge_owned_settings(
        document.as_table_mut(),
        before,
        after,
        parse(&rendered)?.as_table(),
    );
    Ok(document.to_string())
}

/// Write the settings that changed from `before` to `after` into `document`.
///
/// Both sides are complete serializations of the typed settings, so a document
/// key found in neither belongs to another writer or a newer gwt: it stays.
/// `rendered` is `after` as document items. The comparison uses the values,
/// because the text of a hash map has no stable order.
fn merge_owned_settings(
    document: &mut dyn TableLike,
    before: &toml::Table,
    after: &toml::Table,
    rendered: &dyn TableLike,
) {
    for key in before.keys().filter(|key| !after.contains_key(*key)) {
        document.remove(key);
    }
    let empty = toml::Table::new();
    for (key, new) in after {
        let old = before.get(key);
        let Some(item) = rendered.get(key) else {
            continue;
        };
        match (document.get_mut(key), new.as_table(), item.as_table_like()) {
            (Some(current), Some(new_table), Some(item)) if current.is_table_like() => {
                let old_table = old.and_then(toml::Value::as_table).unwrap_or(&empty);
                let current = current.as_table_like_mut().expect("checked table-like");
                merge_owned_settings(current, old_table, new_table, item);
            }
            // An untouched value keeps the text and comments the user wrote,
            // and an untouched default stays out of the file.
            _ if old == Some(new) => {}
            (Some(current), _, _) => {
                let decor = current.as_value().map(|value| value.decor().clone());
                *current = without_positions(item);
                // An inline table silently omits sections, so a value that was
                // written inline is replaced by an inline value.
                if decor.is_some() {
                    current.make_value();
                }
                if let (Some(decor), Some(value)) = (decor, current.as_value_mut()) {
                    *value.decor_mut() = decor;
                }
            }
            (None, _, _) => {
                document.insert(key, without_positions(item));
            }
        }
    }
}

/// A copy whose tables print next to their parent. Positions taken from
/// another document would mix its headers with the ones already in this file.
fn without_positions(item: &Item) -> Item {
    fn clear_table(table: &mut Table) {
        table.set_position(None);
        for (_, item) in table.iter_mut() {
            clear(item);
        }
    }
    fn clear(item: &mut Item) {
        match item {
            Item::Table(table) => clear_table(table),
            Item::ArrayOfTables(tables) => tables.iter_mut().for_each(clear_table),
            Item::None | Item::Value(_) => {}
        }
    }
    let mut item = item.clone();
    clear(&mut item);
    item
}

/// Refresh intervals for the shared PR inventory snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PrInventoryConfig {
    pub cache_ttl_secs: u64,
    pub checks_refresh_secs: u64,
}

impl Default for PrInventoryConfig {
    fn default() -> Self {
        Self {
            cache_ttl_secs: 300,
            checks_refresh_secs: 600,
        }
    }
}

/// What gwt shows when it is opened from the tray or with `gwt open`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenScreen {
    #[default]
    Home,
    /// The screen the browser showed last.
    Last,
}

/// Top-level application settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// App-wide automatic gwt update preference. None is an unmigrated
    /// installation; an explicit false must never import legacy project ON.
    pub auto_apply_updates: Option<bool>,
    /// Release channel the update check follows: `rc` or `stable`. None
    /// follows the channel of the running build (Issue #8213).
    pub update_channel: Option<String>,
    /// When gwt may update by itself: `any` or `night`. None, and a value
    /// this version does not know, mean any time.
    pub update_hours: Option<String>,
    /// Where this computer puts new projects. None follows the project used
    /// last. A project that is already here never moves.
    pub projects_folder: Option<PathBuf>,
    /// Tell the person once a day when this computer used this many million
    /// tokens. `None` tells nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daily_tokens_millions: Option<u32>,
    /// Whether another tool looks once a day at what the Project Manager
    /// decided.
    pub pm_audit: bool,
    /// What gwt shows when it is opened.
    pub open_screen: OpenScreen,
    /// The language of gwt's own screens: `en`, `ja` or `zh-Hans`. None, and a
    /// value this version does not know, follow this computer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screen_language: Option<String>,
    /// Branches that cannot be deleted.
    pub protected_branches: Vec<String>,
    /// Default base branch for new worktrees.
    pub default_base_branch: String,
    /// Worktree root directory override.
    pub worktree_root: Option<PathBuf>,
    /// Enable debug logging.
    pub debug: bool,
    /// Enable performance profiling.
    pub profiling: bool,
    /// Always-on performance collection and budget settings.
    pub perf: PerfConfig,
    /// Detailed diagnostic records (Issue #8214).
    pub developer_mode: crate::DeveloperModeConfig,
    /// Profile management.
    pub profiles: ProfilesConfig,
    /// Voice input configuration.
    pub voice: VoiceConfig,
    /// Agent configuration.
    pub agent: AgentConfig,
    /// Global AI provider defaults (SPEC-1933 FR-006). The active profile may
    /// override individual fields via [`crate::profile::Profile::ai_settings`].
    /// Currently the only reader is [`AISettings::effective_language`] for
    /// narrative output language resolution (SPEC-1933 FR-009 / FR-010).
    pub ai: AISettings,
    /// Board provider selection (SPEC-2959). Defaults to `local`.
    pub board: BoardConfig,
    /// Provider usage display configuration (SPEC-2970).
    pub usage: UsageConfig,
    /// Embedded browser server configuration (SPEC-3287).
    pub server: ServerConfig,
    /// GitHub API budget throttle knobs (SPEC #4093 FR-007).
    pub github_budget: crate::GitHubBudgetConfig,
    /// The mark a person chose for a project, by project key. A project
    /// without one gets its mark from its name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub project_marks: BTreeMap<String, String>,
    /// The picture a person chose in its place: the name of gwt's own copy,
    /// by project key.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub project_pictures: BTreeMap<String, String>,
    /// Workflow filenames allowed for `actions.dispatch`, keyed by `owner/repository`.
    /// An empty map denies every workflow (SPEC #4249 FR-006).
    pub allowed_workflows: BTreeMap<String, Vec<String>>,
    /// Snapshot and running-check refresh intervals for `pr.list`.
    pub pr_inventory: PrInventoryConfig,
    /// Automatic build-artifact reclaim on low disk (Issue #4391).
    pub build_artifact_gc: crate::BuildArtifactGcConfig,
    /// Removal of the worktrees of completed tasks (Issue #5767).
    pub worktree_cleanup: crate::WorktreeCleanupConfig,
    /// Desktop notifications and quiet hours (Issue #3206).
    pub notifications: crate::NotificationsConfig,
    /// How the Work history is taken in (Issue #8150).
    pub work_history: crate::WorkHistoryConfig,
    /// Request tasks shared between one person's machines (Issue #7063).
    pub task_sharing: crate::TaskSharingConfig,
    /// Working on one repository with other people (Issue #7063).
    pub team: crate::TeamConfig,
    /// Canonical verification capacity and disk reservation override.
    pub verification: VerificationConfig,
    /// Automatic exact cleanup recovery (`[project_owner]`).
    pub project_owner: ProjectOwnerConfig,
    /// Shell for the terminals the person opens (`[terminal]`).
    pub terminal: TerminalConfig,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            auto_apply_updates: None,
            update_channel: None,
            update_hours: None,
            projects_folder: None,
            daily_tokens_millions: None,
            pm_audit: true,
            open_screen: OpenScreen::Home,
            screen_language: None,
            protected_branches: vec![
                "main".to_string(),
                "master".to_string(),
                "develop".to_string(),
            ],
            default_base_branch: "main".to_string(),
            worktree_root: None,
            debug: false,
            profiling: false,
            perf: PerfConfig::default(),
            developer_mode: crate::DeveloperModeConfig::default(),
            profiles: ProfilesConfig::default(),
            voice: VoiceConfig::default(),
            agent: AgentConfig::default(),
            ai: AISettings::default(),
            board: BoardConfig::default(),
            usage: UsageConfig::default(),
            server: ServerConfig::default(),
            github_budget: crate::GitHubBudgetConfig::default(),
            project_marks: BTreeMap::new(),
            project_pictures: BTreeMap::new(),
            allowed_workflows: BTreeMap::new(),
            pr_inventory: PrInventoryConfig::default(),
            build_artifact_gc: crate::BuildArtifactGcConfig::default(),
            worktree_cleanup: crate::WorktreeCleanupConfig::default(),
            notifications: crate::NotificationsConfig::default(),
            work_history: crate::WorkHistoryConfig::default(),
            task_sharing: crate::TaskSharingConfig::default(),
            team: crate::TeamConfig::default(),
            verification: VerificationConfig::default(),
            project_owner: ProjectOwnerConfig::default(),
            terminal: TerminalConfig::default(),
        }
    }
}

impl Settings {
    /// Build the global config file path for a known home directory.
    pub fn global_config_path_for_home(home: &Path) -> PathBuf {
        let path = home.join(".gwt").join("config.toml");
        assert_test_path(&path);
        path
    }

    /// Return the global config file path: `~/.gwt/config.toml`.
    pub fn global_config_path() -> Option<PathBuf> {
        user_home().map(|home| Self::global_config_path_for_home(&home))
    }

    /// Load settings from `~/.gwt/config.toml`, falling back to defaults.
    pub fn load() -> Result<Self> {
        let path = match Self::global_config_path() {
            Some(p) if p.exists() => p,
            _ => {
                debug!("No global config found, using defaults");
                return Ok(Self::default());
            }
        };

        Self::load_from_path(&path)
    }

    /// The language gwt's own screens, menus and notifications are shown in.
    /// Without a choice that is English until every screen has its words.
    pub fn shown_language(&self) -> crate::ScreenLanguage {
        self.screen_language
            .as_deref()
            .and_then(crate::ScreenLanguage::from_tag)
            .unwrap_or_default()
    }

    /// Load settings from an explicit path.
    pub fn load_from_path(path: &Path) -> Result<Self> {
        assert_test_path(path);
        let content = std::fs::read_to_string(path).map_err(|e| {
            error!(path = %path.display(), error = %e, "Failed to read config");
            ConfigError::ParseError {
                reason: e.to_string(),
            }
        })?;

        let settings: Self = toml::from_str(&content).map_err(|e| {
            error!(path = %path.display(), error = %e, "Failed to parse config");
            ConfigError::ParseError {
                reason: e.to_string(),
            }
        })?;
        // Legacy agent fields have no runtime consumer. Report the retired
        // built-in without discarding unrelated settings or touching custom
        // agent definitions, which other writers keep in this same file.
        if settings.agent.default_agent.as_deref() == Some("gemini") {
            warn!(path = %path.display(), "agent.default_agent: unknown built-in agent 'gemini'; setting ignored");
        }
        if settings.agent.agent_paths.contains_key("gemini") {
            warn!(path = %path.display(), "agent.agent_paths.gemini: unknown built-in agent 'gemini'; setting ignored");
        }
        Ok(settings)
    }

    /// Save settings to the given path using atomic write.
    ///
    /// Keys this type does not own stay in the file, and a file that cannot be
    /// read as settings is reported instead of being replaced.
    pub fn save(&self, path: &Path) -> Result<()> {
        let guard = settings_write_guard(path)?;
        self.save_unlocked(&guard.target)
    }

    fn save_unlocked(&self, path: &Path) -> Result<()> {
        let content = match std::fs::read_to_string(path) {
            Ok(existing) => self.merged_into(&existing)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => self.to_toml()?,
            Err(error) => {
                return Err(ConfigError::ParseError {
                    reason: error.to_string(),
                })
            }
        };

        write_atomic(path, &content)?;

        info!(path = %path.display(), "Settings saved");
        Ok(())
    }

    fn to_toml(&self) -> Result<String> {
        toml::to_string_pretty(self).map_err(|e| ConfigError::WriteError {
            reason: format!("failed to serialize settings: {e}"),
        })
    }

    /// `existing` with these settings applied and everything else left alone.
    fn merged_into(&self, existing: &str) -> Result<String> {
        let as_table = |settings: &Self| {
            toml::Table::try_from(settings).map_err(|e| ConfigError::WriteError {
                reason: format!("failed to serialize settings: {e}"),
            })
        };
        let previous: Self = toml::from_str(existing).map_err(|error| ConfigError::ParseError {
            reason: error.to_string(),
        })?;
        merged_text(existing, &as_table(&previous)?, &as_table(self)?)
    }

    /// Atomically merge the selected embedded-server port into a config file.
    ///
    /// Unlike a full typed-settings rewrite, this preserves comments, unknown
    /// future keys, and the file's minimal shape. The typed parse still runs
    /// first so malformed or incompatible settings remain fatal.
    pub fn persist_embedded_port(path: &Path, port: NonZeroU16) -> Result<()> {
        let guard = settings_write_guard(path)?;
        let target_path = &guard.target;
        let content = match std::fs::read_to_string(target_path) {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => {
                return Err(ConfigError::ParseError {
                    reason: error.to_string(),
                });
            }
        };

        toml::from_str::<Self>(&content).map_err(|error| ConfigError::ParseError {
            reason: error.to_string(),
        })?;
        let mut document =
            content
                .parse::<DocumentMut>()
                .map_err(|error| ConfigError::ParseError {
                    reason: error.to_string(),
                })?;
        let existing_decor = document
            .as_table()
            .get("server")
            .and_then(|item| item.as_table_like())
            .and_then(|table| table.get("embedded_port"))
            .and_then(|item| item.as_value())
            .map(|value| value.decor().clone());
        if document.as_table().get("server").is_none() {
            document["server"] = Item::Table(Table::new());
        }
        document["server"]["embedded_port"] = value(i64::from(port.get()));
        if let (Some(existing_decor), Some(updated)) = (
            existing_decor,
            document["server"]["embedded_port"].as_value_mut(),
        ) {
            *updated.decor_mut() = existing_decor;
        }

        write_atomic(target_path, &document.to_string())?;
        info!(path = %path.display(), port = port.get(), "Embedded server port saved");
        Ok(())
    }

    /// Save settings to the global config path.
    pub fn save_global(&self) -> Result<()> {
        let path = Self::global_config_path().ok_or(ConfigError::NoConfigPath)?;
        self.save(&path)
    }

    /// Load, mutate, and save the global config atomically.
    pub fn update_global<F>(mutate: F) -> Result<()>
    where
        F: FnOnce(&mut Self) -> Result<()>,
    {
        let path = Self::global_config_path().ok_or(ConfigError::NoConfigPath)?;
        Self::update_at_path(&path, mutate)
    }

    /// Update an explicit settings file under the same process lock as the
    /// global writer. Used by the Settings service and its isolated tests.
    pub fn update_at_path<F, T>(path: &Path, mutate: F) -> Result<T>
    where
        F: FnOnce(&mut Self) -> Result<T>,
    {
        Self::try_update_at_path(path, mutate)
    }

    pub fn try_update_at_path<F, T, E>(path: &Path, mutate: F) -> std::result::Result<T, E>
    where
        F: FnOnce(&mut Self) -> std::result::Result<T, E>,
        E: From<ConfigError>,
    {
        let guard = settings_write_guard(path)?;
        let path = &guard.target;

        let mut settings = if path.exists() {
            Self::load_from_path(path)?
        } else {
            Self::default()
        };
        let result = mutate(&mut settings)?;
        settings.save_unlocked(path)?;
        Ok(result)
    }

    /// Change only the project assignments. Startup migration must preserve
    /// unrelated settings, comments and unknown keys.
    pub fn update_project_environment_assignments<F>(path: &Path, update: F) -> Result<()>
    where
        F: FnOnce(&mut ProfilesConfig) -> Result<()>,
    {
        let guard = settings_write_guard(path)?;
        let target = &guard.target;
        let content = match std::fs::read_to_string(target) {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error.into()),
        };
        let mut settings: Self =
            toml::from_str(&content).map_err(|error| ConfigError::ParseError {
                reason: error.to_string(),
            })?;
        let before = settings.profiles.project_environments.clone();
        settings.profiles.normalize_active_profile();
        update(&mut settings.profiles)?;
        let assignments = settings.profiles.project_environments;
        if assignments == before {
            return Ok(());
        }
        let mut document =
            content
                .parse::<DocumentMut>()
                .map_err(|error| ConfigError::ParseError {
                    reason: error.to_string(),
                })?;
        let profiles = document
            .as_table_mut()
            .entry("profiles")
            .or_insert(Item::Table(Table::new()))
            .as_table_like_mut()
            .ok_or_else(|| ConfigError::ParseError {
                reason: "profiles must be a table".into(),
            })?;
        if let Some(assignments) = assignments {
            let mut table = Table::new();
            for (key, name) in assignments {
                table.insert(&key, value(name));
            }
            profiles.insert("project_environments", Item::Table(table));
        } else {
            profiles.remove("project_environments");
        }
        write_atomic(target, &document.to_string())
    }

    /// Merge only the app-wide update preference, retaining comments and
    /// unknown keys. Decide migration while holding the settings writer lock.
    pub fn persist_auto_apply_updates<F>(path: &Path, decide: F) -> Result<bool>
    where
        F: FnOnce(Option<bool>) -> Result<bool>,
    {
        Self::persist_top_level(path, "auto_apply_updates", |settings| {
            let enabled = decide(settings.auto_apply_updates)?;
            Ok((enabled, settings.auto_apply_updates == Some(enabled)))
        })
    }

    /// Merge only the hours automatic updates keep to.
    pub fn persist_update_hours(path: &Path, hours: &str) -> Result<()> {
        Self::persist_top_level(path, "update_hours", |settings| {
            Ok((
                hours.to_string(),
                settings.update_hours.as_deref() == Some(hours),
            ))
        })
        .map(|_| ())
    }

    /// Writes one top-level key under the settings writer lock and leaves the
    /// rest of the file as it is. `decide` answers the value, and whether the
    /// file already holds it.
    fn persist_top_level<T, F>(path: &Path, key: &str, decide: F) -> Result<T>
    where
        T: Clone + Into<toml_edit::Value>,
        F: FnOnce(&Self) -> Result<(T, bool)>,
    {
        let guard = settings_write_guard(path)?;
        let target = &guard.target;
        let content = match std::fs::read_to_string(target) {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => {
                return Err(ConfigError::ParseError {
                    reason: error.to_string(),
                })
            }
        };
        let settings: Self = toml::from_str(&content).map_err(|error| ConfigError::ParseError {
            reason: error.to_string(),
        })?;
        let (saved, unchanged) = decide(&settings)?;
        if unchanged {
            return Ok(saved);
        }
        let mut document =
            content
                .parse::<DocumentMut>()
                .map_err(|error| ConfigError::ParseError {
                    reason: error.to_string(),
                })?;
        document[key] = value(saved.clone());
        write_atomic(target, &document.to_string())?;
        Ok(saved)
    }

    /// Read the fixed workflow's policy without creating directories or locks.
    pub fn release_policy_snapshot(path: &Path, repository: &str) -> Result<ReleasePolicySnapshot> {
        Self::workflow_policy_snapshot(path, repository, WorkflowPolicyTarget::Release)
    }

    /// Read one typed fixed workflow's policy without creating directories or locks.
    pub fn workflow_policy_snapshot(
        path: &Path,
        repository: &str,
        target: WorkflowPolicyTarget,
    ) -> Result<ReleasePolicySnapshot> {
        assert_test_path(path);
        target.validate_repository(repository)?;
        let content = match std::fs::read_to_string(path) {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error.into()),
        };
        let settings: Self = toml::from_str(&content).map_err(|error| ConfigError::ParseError {
            reason: error.to_string(),
        })?;
        let allowed = settings
            .allowed_workflows
            .get(repository)
            .is_some_and(|names| names.iter().any(|name| name == target.filename()));
        Ok(ReleasePolicySnapshot { content, allowed })
    }

    /// Merge only `prepare-release.yml` for one already-resolved repository.
    /// The callback performs the caller's CAS, final authorization and pending
    /// receipt publication while all Settings writers are excluded. A callback
    /// error leaves configuration unchanged; it is invoked even for a no-op.
    pub fn with_locked_release_policy<F, T>(
        path: &Path,
        repository: &str,
        allow: bool,
        before_write: F,
    ) -> Result<(T, ReleasePolicySnapshot)>
    where
        F: FnOnce(&ReleasePolicySnapshot, &ReleasePolicySnapshot) -> Result<T>,
    {
        Self::with_locked_workflow_policy(
            path,
            repository,
            WorkflowPolicyTarget::Release,
            allow,
            before_write,
        )
    }

    /// Update one fixed workflow through the shared Settings lock and writer.
    /// The callback runs under that lock before any configuration effect,
    /// including when the requested policy is already present.
    pub fn with_locked_workflow_policy<F, T>(
        path: &Path,
        repository: &str,
        target: WorkflowPolicyTarget,
        allow: bool,
        before_write: F,
    ) -> Result<(T, ReleasePolicySnapshot)>
    where
        F: FnOnce(&ReleasePolicySnapshot, &ReleasePolicySnapshot) -> Result<T>,
    {
        target.validate_repository(repository)?;
        let guard = settings_write_guard(path)?;
        let before = Self::workflow_policy_snapshot(&guard.target, repository, target)?;
        let mut after = before.clone();
        if before.allowed != allow {
            let mut document =
                before
                    .content
                    .parse::<DocumentMut>()
                    .map_err(|error| ConfigError::ParseError {
                        reason: error.to_string(),
                    })?;
            if document.get("allowed_workflows").is_none() {
                document["allowed_workflows"] = Item::Table(Table::new());
            }
            let policies = document["allowed_workflows"]
                .as_table_like_mut()
                .ok_or_else(|| ConfigError::ParseError {
                    reason: "allowed_workflows must be a table".into(),
                })?;
            if policies.get(repository).is_none() {
                policies.insert(repository, value(toml_edit::Array::new()));
            }
            let workflows = policies
                .get_mut(repository)
                .and_then(Item::as_array_mut)
                .ok_or_else(|| ConfigError::ParseError {
                    reason: "repository workflow policy must be an array".into(),
                })?;
            if allow {
                workflows.push(target.filename());
            } else {
                workflows.retain(|name| name.as_str() != Some(target.filename()));
            }
            after = ReleasePolicySnapshot {
                content: document.to_string(),
                allowed: allow,
            };
        }
        let result = before_write(&before, &after)?;
        if after.content != before.content {
            write_atomic(&guard.target, &after.content)?;
        }
        Ok((result, after))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_reconciliation_timeout_is_configurable_and_positive() {
        let settings: Settings =
            toml::from_str("[project_owner]\nreconciliation_timeout_secs = 45\n").unwrap();
        let encoded: toml::Value = toml::from_str(&toml::to_string(&settings).unwrap()).unwrap();
        assert_eq!(
            encoded["project_owner"]["reconciliation_timeout_secs"].as_integer(),
            Some(45)
        );
        assert!(
            toml::from_str::<Settings>("[project_owner]\nreconciliation_timeout_secs = 0\n")
                .is_err()
        );
    }

    #[test]
    fn seat_host_is_off_until_it_is_chosen() {
        assert!(!Settings::default().project_owner.seat_host);
        let settings: Settings = toml::from_str("[project_owner]\nseat_host = true\n").unwrap();
        assert!(settings.project_owner.seat_host);
        assert!(!settings.project_owner.terminal_gwtd);
        assert!(!settings.project_owner.project_lanes);
        assert_eq!(settings.project_owner.reconciliation_timeout_secs, None);
    }

    #[test]
    fn verification_slots_roundtrip_and_reject_zero() {
        let settings: Settings = toml::from_str("[verification]\nslots = 2\n").unwrap();
        let encoded: toml::Value = toml::from_str(&toml::to_string(&settings).unwrap()).unwrap();
        assert_eq!(
            encoded
                .get("verification")
                .and_then(|table| table.get("slots"))
                .and_then(toml::Value::as_integer),
            Some(2)
        );
        assert!(toml::from_str::<Settings>("[verification]\nslots = 0\n").is_err());
        let defaults: toml::Value =
            toml::from_str(&toml::to_string(&Settings::default()).unwrap()).unwrap();
        assert!(defaults
            .get("verification")
            .and_then(|table| table.get("slots"))
            .is_none());
    }

    #[test]
    fn default_settings_are_sane() {
        let s = Settings::default();
        assert_eq!(s.default_base_branch, "main");
        assert!(s.protected_branches.contains(&"main".to_string()));
        assert!(!s.debug);
        assert!(!s.profiling);
        assert!(s.perf.enabled);
        assert_eq!(s.perf.retention_days, 30);
        assert_eq!(s.perf.self_budget_cpu_percent, 1.0);
        assert_eq!(s.perf.budgets, PerfBudgetOverrides::default());
    }

    #[test]
    fn legacy_config_without_perf_section_defaults() {
        let settings: Settings =
            toml::from_str("default_base_branch = \"develop\"\ndebug = true\n").unwrap();

        assert!(settings.perf.enabled);
        assert_eq!(settings.perf.retention_days, 30);
        assert_eq!(settings.perf.self_budget_cpu_percent, 1.0);
        assert_eq!(settings.perf.budgets, PerfBudgetOverrides::default());
    }

    #[test]
    fn perf_config_can_override_collection_and_budgets() {
        let settings: Settings = toml::from_str(
            r#"
[perf]
enabled = false
retention_days = 14
self_budget_cpu_percent = 0.5

[perf.budgets]
ui_response_ms = 80.0
frame_ms = 12.0
gwtd_read_p95_ms = 75.0
gwtd_mutation_p95_ms = 350.0
"#,
        )
        .unwrap();

        assert!(!settings.perf.enabled);
        assert_eq!(settings.perf.retention_days, 14);
        assert_eq!(settings.perf.self_budget_cpu_percent, 0.5);
        assert_eq!(settings.perf.budgets.ui_response_ms, Some(80.0));
        assert_eq!(settings.perf.budgets.frame_ms, Some(12.0));
        assert_eq!(settings.perf.budgets.gwtd_read_p95_ms, Some(75.0));
        assert_eq!(settings.perf.budgets.gwtd_mutation_p95_ms, Some(350.0));
    }

    #[test]
    fn legacy_config_without_usage_section_defaults() {
        // A config written before SPEC-2970 has no [usage] table; Codex
        // (local-only) defaults on while Claude account usage stays opt-in
        // and defaults off (FR-009/FR-013 consent model).
        let s: Settings =
            toml::from_str("default_base_branch = \"main\"\ndebug = false\n").unwrap();
        assert!(s.usage.codex_enabled);
        assert!(!s.usage.claude_account_enabled);
    }

    #[test]
    fn global_config_path_for_home_uses_canonical_layout() {
        let temporary = tempfile::tempdir().unwrap();
        let home = temporary.path();

        assert_eq!(
            Settings::global_config_path_for_home(home),
            home.join(".gwt").join("config.toml")
        );
    }

    #[test]
    fn global_config_path_is_isolated_without_a_scoped_override() {
        let path = Settings::global_config_path().expect("test config path");
        crate::home::assert_test_path(&path);
    }

    #[test]
    #[should_panic(expected = "test HOME isolation")]
    fn explicit_global_config_path_rejects_an_unisolated_home() {
        // Pure path construction: RED never attempts a real-home write.
        Settings::global_config_path_for_home(Path::new("/__gwt_protected_test_home__"));
    }

    #[test]
    #[should_panic(expected = "test HOME isolation")]
    fn settings_update_rejects_unisolated_path_before_mutation() {
        let _: Result<()> = Settings::update_at_path(
            Path::new("/__gwt_protected_test_home__/.gwt/config.toml"),
            |_| panic!("mutation ran before the HOME guard"),
        );
    }

    #[test]
    #[should_panic(expected = "test HOME isolation")]
    fn auto_apply_updates_rejects_unisolated_path_before_decision() {
        let _ = Settings::persist_auto_apply_updates(
            Path::new("/__gwt_protected_test_home__/.gwt/config.toml"),
            |_| panic!("decision ran before the HOME guard"),
        );
    }

    #[test]
    fn config_home_resolution_prefers_env_over_dirs_fallback() {
        use crate::home::resolve_config_home_dir;
        assert_eq!(
            resolve_config_home_dir(
                Some("home-env".into()),
                Some("userprofile-env".into()),
                || Some(PathBuf::from("dirs-home")),
            ),
            Some(PathBuf::from("home-env"))
        );
        assert_eq!(
            resolve_config_home_dir(Some("".into()), Some("userprofile-env".into()), || Some(
                PathBuf::from("dirs-home")
            ),),
            Some(PathBuf::from("userprofile-env"))
        );
        assert_eq!(
            resolve_config_home_dir(Some("".into()), Some("".into()), || Some(PathBuf::from(
                "dirs-home"
            ))),
            Some(PathBuf::from("dirs-home"))
        );
        assert_eq!(resolve_config_home_dir(None, None, || None), None);
    }

    #[test]
    fn roundtrip_toml() {
        let s = Settings {
            debug: true,
            worktree_root: Some(PathBuf::from("/tmp/wt")),
            ..Default::default()
        };
        let toml_str = toml::to_string_pretty(&s).unwrap();
        let loaded: Settings = toml::from_str(&toml_str).unwrap();
        assert!(loaded.debug);
        assert_eq!(loaded.worktree_root, Some(PathBuf::from("/tmp/wt")));
    }

    #[test]
    fn migrated_project_environment_assignments_preserve_unrelated_toml() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original =
            "# keep this comment\nfuture_key = true\n\n[server]\nembedded_port = 47001\n";
        std::fs::write(&path, original).unwrap();

        let migrate = || {
            Settings::update_project_environment_assignments(&path, |profiles| {
                profiles.migrate_environment_assignments(["registered"]);
                Ok(())
            })
            .unwrap();
        };
        migrate();
        let migrated = std::fs::read_to_string(&path).unwrap();
        assert!(migrated.starts_with(original));
        let settings = Settings::load_from_path(&path).unwrap();
        assert_eq!(
            settings.profiles.project_environments.unwrap()["registered"],
            "default"
        );
        migrate();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), migrated);
    }

    #[test]
    fn save_and_load_from_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");

        let s = Settings {
            debug: true,
            default_base_branch: "develop".to_string(),
            ..Default::default()
        };
        s.save(&path).unwrap();

        let loaded = Settings::load_from_path(&path).unwrap();
        assert!(loaded.debug);
        assert_eq!(loaded.default_base_branch, "develop");
    }

    /// The number of Monitor output lines is no longer a setting, but a value
    /// saved by an earlier version stays in the file, whatever is saved next.
    #[test]
    fn a_retired_monitor_line_count_loads_and_survives_other_saves() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "works_preview_lines = 7\ndefault_base_branch = \"develop\"\n",
        )
        .unwrap();
        Settings::update_at_path(&path, |settings| {
            settings.default_base_branch = "main".into();
            Ok(())
        })
        .unwrap();
        let mut loaded = Settings::load_from_path(&path).unwrap();
        assert_eq!(loaded.default_base_branch, "main");
        loaded.debug = true;
        loaded.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("works_preview_lines = 7"), "{text}");
        assert!(text.contains("debug = true"), "{text}");
    }

    #[test]
    fn retired_gemini_settings_warn_without_discarding_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let content = "debug = true\ndefault_base_branch = \"develop\"\n\
            [agent]\ndefault_agent = \"gemini\"\n\
            [agent.agent_paths]\ngemini = \"/usr/bin/gemini\"\ncodex = \"/usr/bin/codex\"\n";
        std::fs::write(&path, content).unwrap();
        let log_path = dir.path().join("warnings.log");
        let log = std::fs::File::create(&log_path).unwrap();
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(move || log.try_clone().unwrap())
            .finish();
        let loaded = tracing::subscriber::with_default(subscriber, || {
            Settings::load_from_path(&path).unwrap()
        });
        assert!(loaded.debug);
        assert_eq!(loaded.default_base_branch, "develop");
        // These legacy fields have no runtime consumer. Keep their data intact;
        // warn instead of substituting another agent or rewriting the file.
        assert_eq!(loaded.agent.default_agent.as_deref(), Some("gemini"));
        assert_eq!(loaded.agent.agent_paths.len(), 2);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), content);
        let warnings = std::fs::read_to_string(log_path).unwrap();
        assert!(warnings.contains("WARN"), "{warnings}");
        assert!(warnings.contains("agent.default_agent"), "{warnings}");
        assert!(warnings.contains("agent.agent_paths.gemini"), "{warnings}");
        assert!(warnings.contains("gemini"), "{warnings}");
        assert!(warnings.contains("ignored"), "{warnings}");
    }

    #[test]
    fn load_from_missing_file_returns_error() {
        let directory = tempfile::tempdir().unwrap();
        let result = Settings::load_from_path(&directory.path().join("missing/config.toml"));
        assert!(result.is_err());
    }

    #[test]
    fn save_creates_parent_directories() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("dir").join("config.toml");

        let s = Settings::default();
        s.save(&path).unwrap();

        assert!(path.exists());
        let loaded = Settings::load_from_path(&path).unwrap();
        assert_eq!(loaded.default_base_branch, "main");
    }

    #[test]
    fn persist_embedded_port_is_serialized_with_global_updates() {
        use std::{
            sync::mpsc::{self, TryRecvError},
            thread,
        };

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "debug = false\n").expect("write config fixture");

        let updater_path = path.clone();
        let (loaded_tx, loaded_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let updater = thread::spawn(move || {
            Settings::update_at_path(&updater_path, |settings| {
                loaded_tx.send(()).expect("signal old snapshot loaded");
                release_rx.recv().expect("release global updater");
                settings.debug = true;
                Ok(())
            })
            .expect("save global update");
        });
        loaded_rx.recv().expect("wait for old snapshot load");

        let (contended_tx, contended_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let persistence_path = path.clone();
        let worker = thread::spawn(move || {
            TEST_UPDATE_LOCK_CONTENTION.with(|observer| {
                observer.replace(Some(Box::new(move || {
                    contended_tx
                        .send(())
                        .expect("report update lock contention");
                })));
            });
            let result = Settings::persist_embedded_port(
                &persistence_path,
                NonZeroU16::new(45000).expect("non-zero fixture port"),
            );
            done_tx.send(result).expect("send persistence result");
        });

        contended_rx
            .recv()
            .expect("port persistence must find the shared settings update lock held");
        assert!(
            matches!(done_rx.try_recv(), Err(TryRecvError::Empty)),
            "port persistence must wait for the shared settings update lock"
        );
        release_tx.send(()).expect("release global updater");
        updater.join().expect("join global updater");

        done_rx
            .recv()
            .expect("persistence must finish after releasing the update lock")
            .expect("persist embedded port after lock release");
        worker.join().expect("join persistence worker");

        let settings = Settings::load_from_path(&path).expect("load merged settings");
        assert!(settings.debug, "the concurrent global update must survive");
        assert_eq!(
            settings.server.embedded_port,
            NonZeroU16::new(45000),
            "the persisted port must survive the concurrent global update"
        );
    }

    #[test]
    fn partial_toml_fills_defaults() {
        let toml_str = r#"
debug = true
"#;
        let loaded: Settings = toml::from_str(toml_str).unwrap();
        assert!(loaded.debug);
        assert_eq!(loaded.default_base_branch, "main");
        assert!(loaded.protected_branches.contains(&"main".to_string()));
    }

    #[test]
    fn pr_inventory_intervals_have_defaults_and_roundtrip_overrides() {
        let defaults = Settings::default().pr_inventory;
        assert_eq!(defaults.cache_ttl_secs, 300);
        assert_eq!(defaults.checks_refresh_secs, 600);
        let settings: Settings =
            toml::from_str("[pr_inventory]\ncache_ttl_secs = 1200\nchecks_refresh_secs = 1800\n")
                .unwrap();
        let restored: Settings = toml::from_str(&toml::to_string(&settings).unwrap()).unwrap();
        assert_eq!(restored.pr_inventory.cache_ttl_secs, 1200);
        assert_eq!(restored.pr_inventory.checks_refresh_secs, 1800);
    }

    #[test]
    fn missing_voice_section_uses_voice_defaults() {
        let toml_str = r#"
debug = true
"#;
        let loaded: Settings = toml::from_str(toml_str).unwrap();
        assert!(loaded.voice.model_path.is_none());
        assert_eq!(loaded.voice.hotkey, "Ctrl+G,v");
        assert_eq!(loaded.voice.input_device, "system_default");
        assert_eq!(loaded.voice.language, "auto");
        assert!(!loaded.voice.enabled);
    }
}
