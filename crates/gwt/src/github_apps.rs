//! gwt's own GitHub App (the spec github-identity-separation).
//!
//! The person makes one App and every agent, the PM and gwt itself write with
//! it, so a pull request of an agent is not the person's own and they can
//! approve it. Which session wrote is in the body
//! ([`crate::session_launch::stamp_github_body`]).
//!
//! Setting up opens GitHub's registration page with the name and the
//! permissions filled in; the person presses "Create GitHub App" and
//! "Install" there and gwt takes the App ID and the key. Another computer
//! adds a key of the same App. An App is removed only when the person chooses
//! it: gwt uninstalls it, deletes the key and opens GitHub's page for deleting
//! the registration, which only the person can finish.
//!
//! This module keeps the record of the App on this computer, one for each
//! GitHub account that owns repositories. The record never holds a secret:
//! the key is in the OS credential store ([`keys`]) and only `gwtd` reads it
//! ([`worker`]). Having an App changes nothing about how a project writes.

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

/// The repository permissions the App needs (FR-006). Administration is never
/// asked for (FR-016), and neither is writing checks: that would let gwt pass
/// the review of its own pull request (FR-003).
pub fn app_permissions() -> BTreeMap<&'static str, &'static str> {
    [
        "actions",
        "contents",
        "discussions",
        "issues",
        "pull_requests",
        "workflows",
    ]
    .map(|name| (name, "write"))
    .into_iter()
    // `checks` and `statuses`: whether CI passed on a pull request.
    .chain(["checks", "metadata", "statuses"].map(|name| (name, "read")))
    .collect()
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
    /// The account that owns the repository the App is for.
    pub account: String,
    #[serde(default)]
    pub organization: bool,
    /// The repository the setup was started for, as `owner/name`. Empty while
    /// only the first setup asked for it.
    pub repository: String,
    pub proposed_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<PendingRegistration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<RegisteredApp>,
    #[serde(default)]
    pub key: KeyState,
    /// Tells this computer's key apart from the others on GitHub. It is not a
    /// secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_fingerprint: Option<String>,
    /// The person's gist names the App, so their other computers find it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub noted: bool,
    /// The account that commits and posts carry. It is not a secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_user_id: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub repositories: BTreeMap<String, RepositoryCheck>,
    /// The projects the person set the App up from, by project key, with their
    /// repository. They start to write with it once it is ready (FR-028).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub starts: BTreeMap<String, String>,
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

/// Who a project writes to GitHub as (FR-028).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Identity {
    /// The person's own login.
    #[default]
    Login,
    /// gwt's App of the account that owns the repository.
    App,
}

/// A project that writes with the App (FR-028).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppProject {
    /// `owner/name`, where the App was ready when the person switched.
    pub repository: String,
}

/// Where the setup of an App stands (FR-038).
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
    /// The App and its key are here. Whether it is installed is asked for
    /// each repository.
    Created,
    NotInstalled,
    PermissionsMissing,
    /// GitHub gives no token right now.
    WriteStopped,
    Ready,
}

impl AppRecord {
    /// Where it stands for `repository`, or for an account by itself.
    pub fn status(&self, repository: &str, now: u64) -> SetupStatus {
        let Some(app) = &self.app else {
            return match &self.pending {
                None => SetupStatus::NotCreated,
                Some(pending) if pending.expired(now) => SetupStatus::NotReturned,
                Some(_) => SetupStatus::Waiting,
            };
        };
        if !app.account.eq_ignore_ascii_case(owner_of(repository)) {
            return SetupStatus::WrongAccount;
        }
        if self.key != KeyState::Stored {
            return SetupStatus::KeyMissing;
        }
        if !has_name(repository) {
            return SetupStatus::Created;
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

    /// The App's own page on GitHub, or the list of the account's Apps.
    pub fn settings_url(&self, page: &str) -> String {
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

fn owner_of(repository: &str) -> &str {
    repository.split('/').next().unwrap_or_default()
}

/// Whether this names a repository, not only the account.
fn has_name(repository: &str) -> bool {
    repository.contains('/')
}

pub(crate) fn install_url(slug: &str) -> String {
    format!("https://github.com/apps/{slug}/installations/new")
}

/// The Apps this computer knows.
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
    pub projects: BTreeMap<String, AppProject>,
    /// The account of the person's own login, when gwt last asked GitHub. The
    /// first setup makes the App there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
}

impl Default for AppLedger {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            apps: Vec::new(),
            written_by_removed_apps: BTreeMap::new(),
            projects: BTreeMap::new(),
            person: None,
        }
    }
}

impl AppLedger {
    /// The App of the account that owns `repository`. An App being removed is
    /// no longer used.
    pub fn active(&self, repository: &str) -> Option<&AppRecord> {
        let owner = owner_of(repository);
        self.apps
            .iter()
            .find(|record| record.removal.is_none() && record.account.eq_ignore_ascii_case(owner))
    }

    /// The repositories of the projects that write with the App of `account`.
    pub fn used_by(&self, account: &str) -> Vec<String> {
        let used: BTreeSet<_> = self
            .projects
            .values()
            .map(|project| &project.repository)
            .filter(|repository| owner_of(repository).eq_ignore_ascii_case(account))
            .cloned()
            .collect();
        used.into_iter().collect()
    }

    /// The App that gets no token now, when a project writes with it.
    fn stopped(&self) -> Option<StoppedApp> {
        self.apps
            .iter()
            .filter(|record| record.removal.is_none())
            .find_map(|record| {
                let stop = record.write_stop.as_ref()?;
                let projects: Vec<String> = self
                    .projects
                    .iter()
                    .filter(|(_, project)| {
                        record.status(&project.repository, 0) == SetupStatus::WriteStopped
                    })
                    .map(|(key, _)| key.clone())
                    .collect();
                (!projects.is_empty()).then(|| StoppedApp {
                    reason: stop.reason.clone(),
                    retry_at: stop.retry_at,
                    projects,
                })
            })
    }

    fn set_up(&self) -> bool {
        self.person.as_deref().is_some_and(|person| {
            self.active(person)
                .is_some_and(|record| record.status(person, 0) == SetupStatus::Created)
        })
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

/// What the pages of the projects are told while gwt cannot write with their
/// App (github-identity-separation FR-053).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoppedApp {
    pub reason: String,
    /// Unix seconds. The next write after this asks GitHub again.
    pub retry_at: u64,
    pub projects: Vec<String>,
}

/// The stopped App as last read, with the time the record was written then.
#[derive(Debug, Default)]
pub struct StopWatch {
    written: Option<std::time::SystemTime>,
    pub stopped: Option<StoppedApp>,
}

impl StopWatch {
    /// Read the record again when it changed. `true` when the pages have to
    /// hear of it. GitHub is not asked.
    pub fn refresh(&mut self) -> bool {
        let path = ledger_path();
        let written = fs::metadata(&path)
            .and_then(|metadata| metadata.modified())
            .ok();
        if written == self.written {
            return false;
        }
        // An unreadable record says nothing new.
        let Ok(ledger) = load(&path) else {
            return false;
        };
        self.written = written;
        let stopped = ledger.stopped();
        std::mem::replace(&mut self.stopped, stopped.clone()) != stopped
    }
}

/// Whether this computer can use the person's App. Asks GitHub nothing, so the
/// first setup can wait for it (FR-051).
pub fn set_up_here() -> bool {
    load(&ledger_path()).is_ok_and(|ledger| ledger.set_up())
}

/// Whether the first setup has nothing left to do for the App here: it is set
/// up, or this computer cannot keep its key at all (FR-051).
pub fn settled_here() -> bool {
    keys::unavailable().is_some() || set_up_here()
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
    /// Start or continue the setup for this project's repository, or for the
    /// person's own account. The answer names the page to open.
    SetUp,
    /// Look whether another computer made the App already.
    Find,
    /// Use the App that another computer made: open the page that takes a key.
    AddKey,
    /// Ask GitHub again whether an App is ready.
    Check {
        #[serde(default)]
        record_id: Option<String>,
    },
    /// Clear an App away. The person confirmed the warning.
    Remove {
        record_id: String,
    },
    /// Stop using an App on this computer only: its key here goes, and the
    /// App stays for the others.
    ForgetKey {
        record_id: String,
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
        identity: Identity,
    },
}

/// An App as the settings screen reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppView {
    /// `None` when the account has no App on this computer yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_id: Option<String>,
    /// The account that owns the repositories the App is for.
    pub account: String,
    /// The App's name on GitHub.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The repository `status` is about.
    pub repository: String,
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
    /// The repositories where gwt saw it installed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub installed_on: Vec<String>,
    /// The repositories of the projects that write with it on this computer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub used_by: Vec<String>,
    /// This computer's key, as GitHub lists it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_fingerprint: Option<String>,
    /// The App's page on GitHub, where its keys are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings_url: Option<String>,
}

/// An App that is being removed and is not cleared away yet (FR-045).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftoverAppView {
    pub record_id: String,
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
    /// The project's repository. Empty without a project or a repository.
    pub repository: String,
    /// Who the project writes to GitHub as.
    pub identity: Identity,
    /// The App of the person's own account, whatever project is open. Its
    /// `account` is empty until gwt asked GitHub whose login this is.
    pub mine: AppView,
    /// The App for `repository`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<AppView>,
    /// The Apps of further accounts on this computer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub others: Vec<AppView>,
    pub leftovers: Vec<LeftoverAppView>,
}

impl GithubAppsView {
    /// What the screen shows for `repository`.
    pub fn build(
        ledger: &AppLedger,
        repository: &str,
        project_key: Option<&str>,
        unavailable: Option<String>,
        now: u64,
    ) -> Self {
        let here = ledger.active(repository);
        let person = ledger.person.as_deref().unwrap_or_default();
        let mine = ledger.active(person);
        Self {
            mine: app_view(ledger, mine, person, now),
            unavailable,
            repository: repository.to_string(),
            identity: match project_key {
                Some(key) if ledger.projects.contains_key(key) => Identity::App,
                _ => Identity::Login,
            },
            app: (!repository.is_empty()).then(|| app_view(ledger, here, repository, now)),
            others: ledger
                .apps
                .iter()
                .filter(|record| record.removal.is_none())
                .filter(|record| [here, mine].iter().flatten().all(|shown| *shown != *record))
                .map(|record| app_view(ledger, Some(record), &record.repository, now))
                .collect(),
            leftovers: ledger
                .apps
                .iter()
                .filter_map(|record| {
                    let removal = record.removal.as_ref()?;
                    (removal.stage != RemovalStage::Kept).then(|| LeftoverAppView {
                        record_id: record.record_id.clone(),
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

fn app_view(ledger: &AppLedger, record: Option<&AppRecord>, repository: &str, now: u64) -> AppView {
    let status = record.map_or(SetupStatus::NotCreated, |record| {
        record.status(repository, now)
    });
    let account = record.map_or(owner_of(repository), |record| &record.account);
    AppView {
        record_id: record.map(|record| record.record_id.clone()),
        account: account.to_string(),
        name: record.and_then(|record| Some(record.app.as_ref()?.name.clone())),
        repository: repository.to_string(),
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
        installed_on: record.map_or_else(Vec::new, |record| {
            let checks = record.repositories.iter();
            checks
                .filter(|(_, check)| check.installed)
                .map(|(repository, _)| repository.clone())
                .collect()
        }),
        used_by: ledger.used_by(account),
        key_fingerprint: record
            .filter(|record| record.key == KeyState::Stored)
            .and_then(|record| record.key_fingerprint.clone()),
        settings_url: record
            .filter(|record| record.app.is_some())
            .map(|record| record.settings_url("")),
    }
}

fn can_keep(record: &AppRecord) -> bool {
    record.app.is_some()
        && record.removal.as_ref().is_some_and(|removal| {
            removal.stage == RemovalStage::DeleteRegistration && !removal.installation_may_remain
        })
}
