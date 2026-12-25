//! One GitHub App for each agent (the spec github-identity-separation).
//!
//! Adding an agent opens GitHub's registration page with the name and the
//! permissions filled in; the person presses "Create GitHub App" and
//! "Install" there and gwt takes the App ID and the key. Deleting the agent
//! uninstalls the App, deletes the key and opens GitHub's page for deleting
//! the registration, which only the person can finish.
//!
//! This module keeps the record of the Apps on this computer. The record
//! never holds a secret: the key is in the OS credential store ([`keys`]) and
//! only `gwtd` reads it ([`worker`]). Nothing here changes which account a
//! project writes with.

pub mod engine;
pub mod github;
pub mod identity;
pub mod keys;
pub mod seat;
pub mod web;
pub mod worker;

#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

const SCHEMA_VERSION: u32 = 1;
/// GitHub accepts the code of a new App for one hour.
pub const REGISTRATION_LIFETIME_SECS: u64 = 60 * 60;
/// GitHub's limit for an App name.
pub const APP_NAME_MAX: usize = 34;

/// Who writes with the App.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AppHolder {
    /// One agent of this computer.
    Member { member_id: String },
    /// The overall PM and the projects' PMs share one App.
    Pm,
    /// gwt's own background work.
    Gwtd,
}

impl AppHolder {
    /// A name for messages when no App records the agent's own.
    fn default_label(&self) -> &'static str {
        match self {
            Self::Member { .. } => "this agent",
            Self::Pm => "the PM",
            Self::Gwtd => "gwt",
        }
    }

    /// The repository permissions the App needs (FR-006). Administration is
    /// never asked for here (FR-033).
    pub fn permissions(&self) -> BTreeMap<&'static str, &'static str> {
        let write: &[&str] = match self {
            Self::Member { .. } | Self::Pm => &[
                "actions",
                "contents",
                "discussions",
                "issues",
                "pull_requests",
                "workflows",
            ],
            Self::Gwtd => &["contents", "discussions", "issues", "pull_requests"],
        };
        write
            .iter()
            .map(|name| (*name, "write"))
            // `checks` and `statuses`: whether CI passed on a pull request.
            .chain(["checks", "metadata", "statuses"].map(|name| (name, "read")))
            .collect()
    }
}

/// The registration page is open and GitHub has not come back yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingRegistration {
    /// SHA-256 of the one-time value the return has to carry.
    pub state_sha256: String,
    pub started_at: u64,
}

impl PendingRegistration {
    fn expired(&self, now: u64) -> bool {
        now.saturating_sub(self.started_at) >= REGISTRATION_LIFETIME_SECS
    }
}

/// What GitHub answered about the App.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisteredApp {
    pub app_id: u64,
    pub name: String,
    pub slug: String,
    /// The account GitHub registered the App under.
    pub account: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyState {
    #[default]
    None,
    Stored,
    /// The App exists on GitHub, but its key is not on this computer.
    Missing,
}

/// The last answer about one repository.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryCheck {
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_permissions: Vec<String>,
    pub checked_at: u64,
}

/// The steps of removing an App, in the only order they may run (FR-042).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemovalStage {
    Uninstall,
    DeleteKey,
    /// Only the person can delete the registration.
    DeleteRegistration,
    /// The person keeps the registration. It has no installation and no key.
    Kept,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppRemoval {
    pub stage: RemovalStage,
    pub requested_at: u64,
    #[serde(default)]
    pub attempts: u32,
    /// No automatic retry before this time.
    #[serde(default)]
    pub retry_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// gwt could not act as the App, so an installation may be left until the
    /// registration is deleted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub installation_may_remain: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppRecord {
    pub record_id: String,
    pub holder: AppHolder,
    /// The holder's name when the App was made. It stays after the agent is gone.
    pub label: String,
    /// The account that owns the repository the App is for.
    pub account: String,
    #[serde(default)]
    pub organization: bool,
    /// The repository the setup was started for, as `owner/name`.
    pub repository: String,
    pub proposed_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<PendingRegistration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<RegisteredApp>,
    #[serde(default)]
    pub key: KeyState,
    /// The account that commits and posts carry. It is not a secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_user_id: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub repositories: BTreeMap<String, RepositoryCheck>,
    /// GitHub gave no token, so writing with this App stopped (FR-013).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_stop: Option<WriteStop>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removal: Option<AppRemoval>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteStop {
    pub reason: String,
    /// No new attempt before this time.
    pub retry_at: u64,
}

/// A project that writes with one identity for each agent (FR-028).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeparatedProject {
    /// `owner/name`, where every App was ready when the person switched.
    pub repository: String,
}

/// Where the setup of one App stands (FR-038).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupStatus {
    NotCreated,
    /// The registration page is open.
    Waiting,
    /// An hour passed and GitHub never came back.
    NotReturned,
    KeyMissing,
    /// The App belongs to another account than the repository.
    WrongAccount,
    NotInstalled,
    PermissionsMissing,
    /// GitHub gives no token right now.
    WriteStopped,
    Ready,
}

impl AppRecord {
    pub fn status(&self, repository: &str, now: u64) -> SetupStatus {
        let Some(app) = &self.app else {
            return match &self.pending {
                None => SetupStatus::NotCreated,
                Some(pending) if pending.expired(now) => SetupStatus::NotReturned,
                Some(_) => SetupStatus::Waiting,
            };
        };
        let owner = repository.split('/').next().unwrap_or_default();
        if !app.account.eq_ignore_ascii_case(owner) {
            return SetupStatus::WrongAccount;
        }
        if self.key != KeyState::Stored {
            return SetupStatus::KeyMissing;
        }
        match self.repositories.get(repository) {
            Some(check) if check.installed && check.missing_permissions.is_empty() => {
                match self.write_stop {
                    Some(_) => SetupStatus::WriteStopped,
                    None => SetupStatus::Ready,
                }
            }
            Some(check) if check.installed => SetupStatus::PermissionsMissing,
            _ => SetupStatus::NotInstalled,
        }
    }

    fn settings_url(&self, page: &str) -> String {
        let (account, organization) = (self.account_of_app(), self.organization);
        let base = if organization {
            format!("https://github.com/organizations/{account}/settings/apps")
        } else {
            "https://github.com/settings/apps".to_string()
        };
        match &self.app {
            Some(app) => format!("{base}/{}/{page}", app.slug),
            None => base,
        }
    }

    fn account_of_app(&self) -> &str {
        self.app.as_ref().map_or(&self.account, |app| &app.account)
    }

    /// The page the person opens to repair [`Self::status`]. `None` means the
    /// setup is started again from gwt.
    fn repair_url(&self, status: SetupStatus) -> Option<String> {
        match status {
            SetupStatus::NotInstalled => self.app.as_ref().map(|app| install_url(&app.slug)),
            SetupStatus::PermissionsMissing => Some(self.settings_url("permissions")),
            SetupStatus::NotReturned => Some(self.settings_url("")),
            _ => None,
        }
    }

    /// `name[bot]`, as GitHub shows the author.
    pub fn bot_login(&self) -> Option<String> {
        self.app.as_ref().map(|app| format!("{}[bot]", app.slug))
    }

    /// The name of this App's key in the credential store.
    pub(crate) fn key_name(&self) -> &str {
        &self.record_id
    }
}

pub(crate) fn install_url(slug: &str) -> String {
    format!("https://github.com/apps/{slug}/installations/new")
}

/// The record of this computer's Apps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppLedger {
    pub schema_version: u32,
    #[serde(default)]
    pub apps: Vec<AppRecord>,
    /// Open Issues and pull requests that a removed App wrote, by repository
    /// (FR-047). GitHub may show another author once the App is deleted.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub written_by_removed_apps: BTreeMap<String, BTreeSet<u64>>,
    /// The projects the person switched, by project key. Every other project
    /// writes with the person's login.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub projects: BTreeMap<String, SeparatedProject>,
}

impl Default for AppLedger {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            apps: Vec::new(),
            written_by_removed_apps: BTreeMap::new(),
            projects: BTreeMap::new(),
        }
    }
}

impl AppLedger {
    /// The App `holder` uses. An App being removed is no longer used.
    pub fn active(&self, holder: &AppHolder) -> Option<&AppRecord> {
        self.apps
            .iter()
            .find(|record| record.removal.is_none() && record.holder == *holder)
    }

    fn record_mut(&mut self, record_id: &str) -> Option<&mut AppRecord> {
        self.apps
            .iter_mut()
            .find(|record| record.record_id == record_id)
    }
}

pub fn ledger_path() -> PathBuf {
    gwt_core::paths::gwt_home().join("machine-state/github-apps.json")
}

/// A missing record means that no App was ever set up. An unreadable one is
/// an error: guessing could make a second App or forget one to remove.
pub fn load(path: &Path) -> io::Result<AppLedger> {
    let ledger: AppLedger = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(AppLedger::default()),
        Err(error) => return Err(error),
    };
    if ledger.schema_version != SCHEMA_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the GitHub App record was written by another gwt version",
        ));
    }
    Ok(ledger)
}

fn save(path: &Path, ledger: &AppLedger) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(ledger).map_err(io::Error::other)?;
    gwt_config::atomic::write_atomic(path, &text).map_err(io::Error::other)
}

/// What the settings screen asks for. Only the person may ask: the PM and the
/// agents are never offered it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GithubAppsAction {
    Read,
    /// Start or continue the setup. The answer names the page to open.
    SetUp {
        holder: AppHolder,
    },
    /// Ask GitHub again whether the App is ready.
    Check {
        holder: AppHolder,
    },
    RetryRemoval {
        record_id: String,
    },
    /// The person deleted the registration on GitHub.
    ConfirmDeleted {
        record_id: String,
    },
    /// The person keeps the registration, which can no longer write.
    KeepRegistration {
        record_id: String,
    },
    /// Choose who this project writes to GitHub as (FR-028).
    SetIdentity {
        /// One identity for each agent, or the person's login for all.
        separate: bool,
    },
}

/// Everyone on this computer who writes to GitHub, with the name shown.
pub fn known_holders() -> Result<Vec<(AppHolder, String)>, String> {
    let snapshot =
        crate::agent_registry::SessionMemberSnapshot::load().map_err(|error| error.to_string())?;
    let pm = snapshot
        .dedicated_pm()
        .map(|member| member.agent_member_id.clone());
    Ok([
        (AppHolder::Pm, "pm".to_string()),
        (AppHolder::Gwtd, "gwtd".to_string()),
    ]
    .into_iter()
    .chain(
        snapshot
            .registered_members()
            .into_iter()
            .filter(|(member_id, _)| pm.as_ref() != Some(member_id))
            .map(|(member_id, name)| (AppHolder::Member { member_id }, name)),
    )
    .collect())
}

/// Clear away the Apps of agents that were deleted. Called after a deletion
/// and when gwt starts; it does nothing on a computer without Apps.
pub fn follow_deleted_agents() {
    if !ledger_path().exists() {
        return;
    }
    match crate::agent_registry::SessionMemberSnapshot::load() {
        Ok(snapshot) => worker::follow_members(
            snapshot
                .registered_members()
                .into_iter()
                .map(|(member_id, _)| member_id)
                .collect(),
        ),
        Err(error) => {
            tracing::warn!(%error, "the agents are not known; no GitHub App is removed");
        }
    }
}

/// One holder as the settings screen reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppHolderView {
    pub holder: AppHolder,
    pub label: String,
    pub status: SetupStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_login: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_permissions: Vec<String>,
    /// Why writing with this App stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_stop: Option<String>,
    /// The GitHub page that repairs the status, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair_url: Option<String>,
}

/// An App whose agent is gone and that is not cleared away yet (FR-045).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftoverAppView {
    pub record_id: String,
    pub label: String,
    /// The App's name on GitHub, or the name gwt proposed when GitHub never
    /// came back.
    pub name: String,
    pub stage: RemovalStage,
    /// GitHub never confirmed this App, so it may not exist.
    pub unconfirmed: bool,
    pub installation_may_remain: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// GitHub's page with "Delete GitHub App".
    pub delete_url: String,
    /// The registration may stay: it has no installation and no key.
    pub can_keep: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubAppsView {
    /// Why this computer cannot use Apps. `None` when it can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    pub repository: String,
    /// The project writes with one identity for each agent. Otherwise it
    /// writes with the person's login.
    pub separate: bool,
    pub holders: Vec<AppHolderView>,
    pub leftovers: Vec<LeftoverAppView>,
}

impl GithubAppsView {
    /// What the screen shows for `holders` in `repository`.
    pub fn build(
        ledger: &AppLedger,
        repository: &str,
        project_key: Option<&str>,
        holders: &[(AppHolder, String)],
        unavailable: Option<String>,
        now: u64,
    ) -> Self {
        Self {
            unavailable,
            repository: repository.to_string(),
            separate: project_key.is_some_and(|key| ledger.projects.contains_key(key)),
            holders: holders
                .iter()
                .map(|(holder, label)| {
                    let record = ledger.active(holder);
                    let status = record.map_or(SetupStatus::NotCreated, |record| {
                        record.status(repository, now)
                    });
                    AppHolderView {
                        holder: holder.clone(),
                        label: label.clone(),
                        status,
                        bot_login: record.and_then(AppRecord::bot_login),
                        missing_permissions: record
                            .and_then(|record| record.repositories.get(repository))
                            .map(|check| check.missing_permissions.clone())
                            .unwrap_or_default(),
                        write_stop: record
                            .and_then(|record| record.write_stop.as_ref())
                            .map(|stop| stop.reason.clone()),
                        repair_url: record.and_then(|record| record.repair_url(status)),
                    }
                })
                .collect(),
            leftovers: ledger
                .apps
                .iter()
                .filter_map(|record| {
                    let removal = record.removal.as_ref()?;
                    (removal.stage != RemovalStage::Kept).then(|| LeftoverAppView {
                        record_id: record.record_id.clone(),
                        label: record.label.clone(),
                        name: record
                            .app
                            .as_ref()
                            .map_or(&record.proposed_name, |app| &app.name)
                            .clone(),
                        stage: removal.stage,
                        unconfirmed: record.app.is_none(),
                        installation_may_remain: removal.installation_may_remain,
                        error: removal.error.clone(),
                        delete_url: record.settings_url("advanced"),
                        can_keep: can_keep(record),
                    })
                })
                .collect(),
        }
    }
}

fn can_keep(record: &AppRecord) -> bool {
    record.app.is_some()
        && record.removal.as_ref().is_some_and(|removal| {
            removal.stage == RemovalStage::DeleteRegistration && !removal.installation_may_remain
        })
}
