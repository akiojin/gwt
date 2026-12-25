//! Setting an App up and clearing it away. Every step is recorded before the
//! next one starts, so a restart continues where the last run stopped.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use gwt_core::operation_deadline::NamedFileLock;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::issue_monitor_review_check::key_fingerprint;

use super::{
    app_permissions,
    github::{AppCredentials, GitHubApps, GitHubError, Installation},
    has_name, install_url,
    keys::SecretStore,
    load, save, AppLedger, AppRecord, AppRemoval, KeyState, PendingRegistration, RegisteredApp,
    RemovalStage, RepositoryCheck, SetupStatus, APP_NAME_MAX,
};

const HOMEPAGE: &str = "https://github.com/akiojin/gwt";
/// Waiting time before an automatic retry of a removal, by attempt.
const RETRY_AFTER_SECS: [u64; 4] = [60, 5 * 60, 15 * 60, 60 * 60];

/// What the browser needs to open GitHub's registration page. The return
/// address is added by the page that sends it ([`super::web`]).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RegistrationForm {
    pub record_id: String,
    /// GitHub's page the form is sent to.
    pub action: String,
    /// One-time value GitHub hands back. Only its hash is recorded.
    pub state: String,
    pub manifest: Value,
    /// The repository the person installs the App on next. Without one, that
    /// waits until a project is opened (FR-051).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
}

/// Where the person continues after [`Engine::begin`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NextStep {
    /// Open GitHub's registration page.
    Register(RegistrationForm),
    /// The App exists; open this GitHub page.
    Open { url: String },
    /// The App exists, but this computer has no key of it.
    AddKey,
    /// Nothing is left to do.
    Ready,
}

const NO_REPOSITORY: &str = "The project has no GitHub repository.";
/// FR-015: gwt cannot sign as an App.
pub(super) const SIGNATURES_REQUIRED: &str =
    "This repository accepts only signed commits, which a GitHub App cannot make.";
/// The tokens of posts that an earlier version kept apart. None is made any
/// more, but one can still be in the credential store.
const FORMER_TOKEN_USE: &str = "discuss";
/// How long a token is used. GitHub ends it after an hour.
const TOKEN_USED_SECS: u64 = 50 * 60;
/// Waiting time after GitHub gave no token.
const TOKEN_RETRY_SECS: u64 = 60;

/// What a token is for. Each use gets only the permissions it needs (FR-008).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenUse {
    /// Issues, pull requests, comments and CI, for an agent that asked gwt.
    Operate,
    /// gwt's own work: the same and Discussions (FR-007).
    Service,
    /// `git push`.
    Push,
    /// The agent's own `gh`, which can only read.
    Read,
}

impl TokenUse {
    const ALL: [Self; 4] = [Self::Operate, Self::Service, Self::Push, Self::Read];

    pub fn permissions(self) -> BTreeMap<&'static str, &'static str> {
        app_permissions()
            .into_iter()
            .filter(|(name, _)| match self {
                Self::Operate => *name != "discussions",
                Self::Service => true,
                Self::Push => ["contents", "metadata", "workflows"].contains(name),
                // GitHub has no read level for changing CI definitions.
                Self::Read => *name != "workflows",
            })
            .map(|(name, level)| (name, if self == Self::Read { "read" } else { level }))
            .collect()
    }

    fn name(self) -> &'static str {
        match self {
            Self::Operate => "operate",
            Self::Service => "service",
            Self::Push => "push",
            Self::Read => "read",
        }
    }
}

/// A token as the credential store holds it.
#[derive(serde::Serialize, serde::Deserialize)]
struct SavedToken {
    token: String,
    until: u64,
}

fn token_name(record: &AppRecord, repository: &str, use_: &str) -> String {
    let repository = sha256(&repository.to_ascii_lowercase());
    format!("{}-{}-{}", record.key_name(), use_, &repository[..16])
}

fn no_token(reason: &str) -> String {
    format!(
        "Nothing was written to GitHub with gwt's App: {}. gwt does not use your own login instead.",
        reason.trim_end_matches('.')
    )
}

pub struct Engine<'a> {
    pub ledger_path: PathBuf,
    pub keys: &'a dyn SecretStore,
    pub github: GitHubApps,
    /// What only this computer can tell about a repository, before a project
    /// is switched (FR-029).
    pub usable: fn(&str) -> Result<(), String>,
    /// The person's own login, to look for an App made on another computer.
    pub login: fn() -> Option<String>,
    /// Unix time in seconds.
    pub now: u64,
}

impl Engine<'_> {
    /// One App operation runs at a time on this computer, so a return and a
    /// removal never see each other's half-written record.
    fn exclusive(&self) -> Result<NamedFileLock, String> {
        if let Some(parent) = self.ledger_path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        NamedFileLock::acquire(&self.ledger_path.with_extension("lock"), "github_apps")
            .map_err(|error| error.to_string())
    }

    fn load(&self) -> Result<AppLedger, String> {
        load(&self.ledger_path).map_err(|error| error.to_string())
    }

    fn save(&self, ledger: &AppLedger) -> Result<(), String> {
        save(&self.ledger_path, ledger).map_err(|error| error.to_string())
    }

    /// What an empty `repository` stands for: the account of the person's own
    /// login, so the App can be made before any project is open (FR-051).
    fn target(&self, ledger: &mut AppLedger, repository: &str) -> Result<String, String> {
        if !repository.is_empty() {
            let known = ledger.person.as_deref() == Some(repository);
            return if has_name(repository) || known {
                Ok(repository.to_string())
            } else {
                Err(NO_REPOSITORY.to_string())
            };
        }
        let login = (self.login)().ok_or("Sign in to GitHub first.")?;
        let person = self
            .github
            .person(&login)
            .map_err(|error| error.to_string())?;
        account_of(&person)?;
        if ledger.person.as_deref() != Some(&person) {
            ledger.person = Some(person.clone());
            self.save(ledger)?;
        }
        Ok(person)
    }

    /// Start or continue the setup of the App for `repository`, or without one
    /// for the person's own account. `project` writes with the App as soon as
    /// it is ready.
    pub fn begin(&self, repository: &str, project: Option<&str>) -> Result<NextStep, String> {
        // Only a repository can be set up from a project.
        if repository.is_empty() && project.is_some() {
            return Err(NO_REPOSITORY.to_string());
        }
        let _lock = self.exclusive()?;
        let mut ledger = self.load()?;
        let target = self.target(&mut ledger, repository)?;
        let repository = target.as_str();
        let account = account_of(repository)?;
        let named = has_name(repository);
        let wanted = ledger
            .active(repository)
            .map(|record| record.record_id.clone());
        if let (Some(record_id), Some(project)) = (wanted, project) {
            start_with(&mut ledger, &record_id, project, repository);
            self.save(&ledger)?;
        }
        if let Some(record) = ledger.active(repository) {
            match record.status(repository, self.now) {
                SetupStatus::Ready | SetupStatus::WriteStopped | SetupStatus::Created => {
                    return Ok(NextStep::Ready)
                }
                status @ (SetupStatus::NotInstalled | SetupStatus::PermissionsMissing) => {
                    if let Some(url) = record.repair_url(status) {
                        // GitHub's return names only the App.
                        let record_id = record.record_id.clone();
                        let record = ledger.record_mut(&record_id).expect("active record");
                        record.repository = repository.to_string();
                        self.save(&ledger)?;
                        return Ok(NextStep::Open { url });
                    }
                }
                // The App is on GitHub, and another computer may use it.
                SetupStatus::KeyMissing => return Ok(NextStep::AddKey),
                // This App can never write here. It is cleared away, and a
                // new one takes its place.
                SetupStatus::WrongAccount => {
                    let record_id = record.record_id.clone();
                    request_removal(&mut ledger, &record_id, self.now);
                }
                SetupStatus::NotCreated | SetupStatus::Waiting | SetupStatus::NotReturned => {}
            }
        }
        // Without a place for the key, the App would be useless on GitHub.
        self.keys.probe()?;
        if let Some(record_id) = self.adopt(&mut ledger, repository)? {
            if let Some(project) = project {
                start_with(&mut ledger, &record_id, project, repository);
            }
            self.save(&ledger)?;
            return Ok(NextStep::AddKey);
        }
        let organization = self
            .github
            .is_organization(account)
            .map_err(|error| error.to_string())?;
        let name = self.free_name(account);
        let state = random_value()?;
        let pending = PendingRegistration {
            state_sha256: sha256(&state),
            started_at: self.now,
        };
        let record_id = match ledger
            .active(repository)
            .map(|record| record.record_id.clone())
        {
            Some(record_id) => record_id,
            None => {
                let record_id = uuid::Uuid::new_v4().to_string();
                ledger
                    .apps
                    .push(new_record(&record_id, account, organization, repository));
                record_id
            }
        };
        let record = ledger.record_mut(&record_id).expect("active record");
        record.organization = organization;
        if named {
            record.repository = repository.to_string();
        }
        record.proposed_name = name.clone();
        // An earlier page for the same account can no longer return.
        record.pending = Some(pending);
        if let Some(project) = project {
            start_with(&mut ledger, &record_id, project, repository);
        }
        self.save(&ledger)?;
        Ok(NextStep::Register(RegistrationForm {
            record_id,
            action: if organization {
                format!("https://github.com/organizations/{account}/settings/apps/new")
            } else {
                "https://github.com/settings/apps/new".to_string()
            },
            state,
            manifest: manifest(&name),
            repository: named.then(|| repository.to_string()),
        }))
    }

    /// Look for the App another computer made, so that this one asks for a key
    /// instead of a second App (FR-048).
    pub fn find(&self, repository: &str) -> Result<(), String> {
        let _lock = self.exclusive()?;
        let mut ledger = self.load()?;
        let target = self.target(&mut ledger, repository)?;
        match self.adopt(&mut ledger, &target)? {
            Some(_) => self.save(&ledger),
            None => Ok(()),
        }
    }

    fn adopt(&self, ledger: &mut AppLedger, repository: &str) -> Result<Option<String>, String> {
        let account = account_of(repository)?;
        if ledger.active(repository).is_some_and(|record| {
            match record.status(repository, self.now) {
                SetupStatus::NotCreated | SetupStatus::NotReturned => false,
                // The registration is open here, or the App is known.
                _ => true,
            }
        }) {
            return Ok(None);
        }
        let Some(app) = self
            .app_elsewhere(account, repository)
            .map_err(|error| error.to_string())?
        else {
            return Ok(None);
        };
        // One the person removed here does not come back by itself.
        let removed = |record: &AppRecord| {
            record.removal.is_some()
                && record
                    .app
                    .as_ref()
                    .is_some_and(|known| known.app_id == app.app_id)
        };
        if ledger.apps.iter().any(removed) {
            return Ok(None);
        }
        let organization = self
            .github
            .is_organization(account)
            .map_err(|error| error.to_string())?;
        let known = ledger
            .active(repository)
            .map(|record| record.record_id.clone());
        let record_id = known.unwrap_or_else(|| {
            let record_id = uuid::Uuid::new_v4().to_string();
            ledger
                .apps
                .push(new_record(&record_id, account, organization, repository));
            record_id
        });
        let record = ledger.record_mut(&record_id).expect("active record");
        record.organization = organization;
        record.pending = None;
        record.proposed_name = app.name.clone();
        record.app = Some(app);
        record.key = KeyState::Missing;
        Ok(Some(record_id))
    }

    /// The App another computer made: the person's gist names it, or it wrote to
    /// this repository.
    fn app_elsewhere(
        &self,
        account: &str,
        repository: &str,
    ) -> Result<Option<RegisteredApp>, GitHubError> {
        let login = (self.login)();
        let noted = match login.as_deref().map(|login| self.github.noted_apps(login)) {
            Some(Err(error)) if error.is_temporary() && error.status != Some(403) => {
                return Err(error)
            }
            // A login that may not read gists leaves the other way.
            Some(Ok(noted)) => noted.apps,
            _ => Vec::new(),
        };
        let named = noted
            .into_iter()
            .find(|app| app.account.eq_ignore_ascii_case(account));
        // The person can delete an App on GitHub without gwt. Its name is free
        // then, and the note says nothing any more.
        if let Some(app) = named {
            if self.github.name_is_taken(&app.slug).unwrap_or(true) {
                return Ok(Some(app));
            }
        }
        if !has_name(repository) {
            return Ok(None);
        }
        self.github
            .app_that_wrote(login.as_deref(), account, repository)
    }

    /// Name the App in the person's gist, or take it out. Only finding it from
    /// another computer depends on this, so a failure stops nothing.
    fn note(&self, app: &RegisteredApp, keep: bool) -> bool {
        let written = (|| {
            let login = (self.login)()?;
            let mut noted = self.github.noted_apps(&login).ok()?;
            let before = noted.apps.clone();
            noted.apps.retain(|known| {
                if keep {
                    !known.account.eq_ignore_ascii_case(&app.account)
                } else {
                    known.app_id != app.app_id
                }
            });
            if keep {
                noted.apps.push(app.clone());
            }
            if noted.apps == before {
                return Some(());
            }
            self.github.note_apps(&login, &noted).ok()
        })()
        .is_some();
        if !written {
            tracing::warn!("the person's gist does not name the GitHub App as it is now");
        }
        written
    }

    /// The proposed name, or a unique one when it is taken or GitHub did not
    /// say. The person can still change the name on GitHub.
    fn free_name(&self, account: &str) -> String {
        let [first, unique] = proposed_names(account);
        match self.github.name_is_taken(&first) {
            Ok(false) => first,
            Ok(true) | Err(_) => unique,
        }
    }

    /// GitHub came back with the code of a new App. Returns the page where
    /// the person installs it.
    pub fn complete(&self, state: &str, code: &str) -> Result<NextStep, String> {
        const REFUSED: &str =
            "This return does not belong to an App setup that is open. Start again from gwt.";
        let state = sha256(state);
        let _lock = self.exclusive()?;
        let mut ledger = self.load()?;
        let record = ledger
            .apps
            .iter_mut()
            .find(|record| {
                record.removal.is_none()
                    && record
                        .pending
                        .as_ref()
                        .is_some_and(|pending| same(&pending.state_sha256, &state))
            })
            .filter(|record| {
                record
                    .pending
                    .as_ref()
                    .is_some_and(|pending| !pending.expired(self.now))
            })
            .ok_or(REFUSED)?;
        if !is_code(code) {
            return Err(REFUSED.to_string());
        }
        let app = match self.github.convert(code) {
            Ok(app) => app,
            // The value stays valid, so reloading the page tries again.
            Err(error) if error.is_temporary() => return Err(error.to_string()),
            Err(error) => {
                record.pending = None;
                self.save(&ledger)?;
                return Err(error.to_string());
            }
        };
        let record_id = record.record_id.clone();
        let key_name = record.key_name().to_string();
        let slug = app.slug.clone();
        // Without a project there is no repository to install it on yet.
        let installs = has_name(&record.repository);
        let account_matches = app.owner.login.eq_ignore_ascii_case(&record.account);
        record.pending = None;
        record.app = Some(RegisteredApp {
            app_id: app.id,
            name: app.name,
            slug: app.slug,
            account: app.owner.login,
        });
        // Recorded first: if the key cannot be saved, the App is still known.
        record.key = KeyState::Missing;
        self.save(&ledger)?;
        self.keys.put(&key_name, &app.pem)?;
        let record = ledger.record_mut(&record_id).expect("saved record");
        record.key = KeyState::Stored;
        record.key_fingerprint = key_fingerprint(&app.pem).ok();
        if let Some(app) = record.app.clone().filter(|_| account_matches) {
            record.noted = self.note(&app, true);
        }
        self.save(&ledger)?;
        if !account_matches {
            return Err(
                "The App was registered under another account than the repository's owner. \
                 Sign in to GitHub as the owner and set it up again from gwt."
                    .to_string(),
            );
        }
        Ok(if installs {
            NextStep::Open {
                url: install_url(&slug),
            }
        } else {
            NextStep::Ready
        })
    }

    /// Use an App that another computer made, with a key the person created on
    /// GitHub for this one (FR-048). Nothing is recorded unless GitHub accepts
    /// the key as that App.
    pub fn add_key(
        &self,
        repository: &str,
        project: Option<&str>,
        app_id: u64,
        key: &str,
    ) -> Result<NextStep, String> {
        let target;
        let record_id = {
            let _lock = self.exclusive()?;
            let mut ledger = self.load()?;
            target = self.target(&mut ledger, repository)?;
            let repository = target.as_str();
            let account = account_of(repository)?;
            let known = ledger.active(repository).cloned();
            if known
                .as_ref()
                .and_then(|record| record.app.as_ref())
                .is_some_and(|app| app.app_id != app_id)
            {
                return Err(format!(
                    "gwt already uses another App for {account} on this computer. Remove that one first."
                ));
            }
            self.keys.probe()?;
            let app = self
                .github
                .app(&AppCredentials {
                    app_id,
                    private_key_pem: key.to_string(),
                })
                .map_err(|error| match error.status {
                    Some(401 | 404) => {
                        "GitHub does not accept this key for this App ID.".to_string()
                    }
                    _ => error.to_string(),
                })?;
            if !app.account.eq_ignore_ascii_case(account) {
                return Err(format!("This App does not belong to {account}."));
            }
            let organization = self
                .github
                .is_organization(account)
                .map_err(|error| error.to_string())?;
            let mut record = known.unwrap_or_else(|| {
                new_record(
                    &uuid::Uuid::new_v4().to_string(),
                    account,
                    organization,
                    repository,
                )
            });
            record.pending = None;
            record.proposed_name = app.name.clone();
            record.app = Some(app);
            record.key = KeyState::Stored;
            record.key_fingerprint = key_fingerprint(key).ok();
            self.keys.put(record.key_name(), key)?;
            let record_id = record.record_id.clone();
            match ledger.record_mut(&record_id) {
                Some(known) => *known = record,
                None => ledger.apps.push(record),
            }
            self.save(&ledger)?;
            record_id
        };
        let repository = target.as_str();
        self.check(&record_id, Some(repository))?;
        let next = self.begin(repository, project)?;
        self.start_projects(&record_id)?;
        Ok(next)
    }

    /// Switch the projects the App was set up from, now that it is ready. What
    /// keeps one from switching is said once.
    pub fn start_projects(&self, record_id: &str) -> Result<(), String> {
        let mut ledger = self.load()?;
        let Some(record) = ledger.record_mut(record_id).cloned() else {
            return Ok(());
        };
        let mut kept = Ok(());
        for (project, repository) in &record.starts {
            if record.status(repository, self.now) != SetupStatus::Ready {
                continue;
            }
            {
                let _lock = self.exclusive()?;
                let mut ledger = self.load()?;
                if let Some(record) = ledger.record_mut(record_id) {
                    record.starts.remove(project);
                }
                self.save(&ledger)?;
            }
            kept = kept.and(self.switch(project, repository));
        }
        kept
    }

    /// Ask GitHub whether the App can write to `repository`. For an account
    /// it asks only whether this computer's key still belongs to the App.
    pub fn check(&self, record_id: &str, repository: Option<&str>) -> Result<(), String> {
        let _lock = self.exclusive()?;
        let mut ledger = self.load()?;
        let record = ledger
            .record_mut(record_id)
            .filter(|record| record.removal.is_none())
            .ok_or("This App is not in use.")?;
        let repository = match repository.unwrap_or(&record.repository) {
            "" => record.account.clone(),
            named => named.to_string(),
        };
        account_of(&repository)?;
        if matches!(
            record.status(&repository, self.now),
            SetupStatus::NotCreated
                | SetupStatus::Waiting
                | SetupStatus::NotReturned
                | SetupStatus::WrongAccount
        ) {
            return Ok(());
        }
        let Some(credentials) = self.credentials(record)? else {
            record.key = KeyState::Missing;
            return self.save(&ledger);
        };
        record.key = KeyState::Stored;
        // The person can rename the App on GitHub.
        let app = match self.github.app(&credentials) {
            // The person deleted this computer's key on GitHub. Another key
            // of the same App repairs it.
            Err(error) if error.status == Some(401) => {
                record.key = KeyState::Missing;
                return self.save(&ledger);
            }
            answer => answer.map_err(|error| error.to_string())?,
        };
        let slug = app.slug.clone();
        if record.app.as_ref() != Some(&app) || !record.noted {
            record.noted = self.note(&app, true);
            record.app = Some(app);
        }
        if !has_name(&repository) {
            return self.save(&ledger);
        }
        let installation = self
            .github
            .repository_installation(&credentials, &repository)
            .map_err(|error| error.to_string())?;
        let check = match &installation {
            Some(installation) if !installation.suspended => RepositoryCheck {
                installed: true,
                missing_permissions: missing_permissions(installation),
                checked_at: self.now,
            },
            _ => RepositoryCheck {
                checked_at: self.now,
                ..RepositoryCheck::default()
            },
        };
        // Ready means that a token really was issued, and commits need the
        // account's ID.
        if let (true, Some(installation)) = (
            check.installed && check.missing_permissions.is_empty(),
            &installation,
        ) {
            let token = self
                .github
                .token(
                    &credentials,
                    installation.id,
                    Some(&repository),
                    &json!({ "metadata": "read" }),
                )
                .map_err(|error| error.to_string())?;
            record.bot_user_id = Some(
                self.github
                    .bot_user_id(&token, &slug)
                    .map_err(|error| error.to_string())?,
            );
        }
        record.repositories.insert(repository, check);
        // GitHub answered, so the next write starts with a new token.
        record.write_stop = None;
        let record = record.clone();
        self.forget_tokens(&record)?;
        self.save(&ledger)
    }

    /// A token of the App for `repository`, for one kind of use. The same token
    /// serves everyone for 50 minutes, so GitHub is asked for at most one in
    /// that time (NF-001).
    pub fn token(&self, repository: &str, use_: TokenUse) -> Result<String, String> {
        let usable = |ledger: &AppLedger| {
            let record = ledger
                .active(repository)
                .ok_or_else(|| no_token("it is not set up for this repository"))?;
            match record.status(repository, self.now) {
                SetupStatus::Ready => {}
                SetupStatus::WriteStopped => {
                    let stop = record.write_stop.as_ref().expect("stopped App");
                    if stop.retry_at > self.now {
                        let wait = (stop.retry_at - self.now).div_ceil(60);
                        return Err(no_token(&format!(
                            "{} gwt tries again in {wait} min",
                            stop.reason
                        )));
                    }
                }
                _ => {
                    return Err(no_token("it is not ready for this repository"));
                }
            }
            Ok(record.clone())
        };
        let name = |record: &AppRecord| token_name(record, repository, use_.name());
        let record = usable(&self.load()?)?;
        if let Some(token) = self.saved_token(&name(&record))? {
            return Ok(token);
        }
        // Another gwtd may have asked GitHub while this one waited.
        let _lock = self.exclusive()?;
        let mut ledger = self.load()?;
        let record = usable(&ledger)?;
        if let Some(token) = self.saved_token(&name(&record))? {
            return Ok(token);
        }
        match self.new_token(&record, repository, use_) {
            Ok(token) => {
                let saved = SavedToken {
                    token: token.clone(),
                    until: self.now + TOKEN_USED_SECS,
                };
                self.keys.put(
                    &name(&record),
                    &serde_json::to_string(&saved).map_err(|_| "a token could not be saved")?,
                )?;
                if record.write_stop.is_some() {
                    ledger
                        .record_mut(&record.record_id)
                        .expect("active App")
                        .write_stop = None;
                    self.save(&ledger)?;
                }
                Ok(token)
            }
            Err(error) => {
                let reason = format!("{error}.");
                ledger
                    .record_mut(&record.record_id)
                    .expect("active App")
                    .write_stop = Some(super::WriteStop {
                    reason: reason.clone(),
                    retry_at: self.now + TOKEN_RETRY_SECS,
                });
                self.save(&ledger)?;
                Err(no_token(&reason))
            }
        }
    }

    /// Let the project write with the App (FR-029). GitHub confirms it first.
    pub fn use_app(&self, project_key: &str, repository: &str) -> Result<(), String> {
        account_of(repository)?;
        let record_id = self
            .load()?
            .active(repository)
            .map(|record| record.record_id.clone())
            .ok_or("gwt has no GitHub App for this repository yet.")?;
        self.check(&record_id, Some(repository))?;
        let ready = self
            .load()?
            .active(repository)
            .is_some_and(|record| record.status(repository, self.now) == SetupStatus::Ready);
        if !ready {
            return Err("The GitHub App is not ready for this repository yet.".to_string());
        }
        self.switch(project_key, repository)
    }

    fn switch(&self, project_key: &str, repository: &str) -> Result<(), String> {
        (self.usable)(repository)?;
        let token = self.token(repository, TokenUse::Service)?;
        if self
            .github
            .requires_signed_commits(&token, repository)
            .map_err(|error| error.to_string())?
        {
            return Err(SIGNATURES_REQUIRED.to_string());
        }
        let _lock = self.exclusive()?;
        let mut ledger = self.load()?;
        ledger.projects.insert(
            project_key.to_string(),
            super::AppProject {
                repository: repository.to_string(),
            },
        );
        self.save(&ledger)
    }

    /// Let the project write with the person's login again (FR-031). Needs
    /// nothing from GitHub, so it works whatever is broken.
    pub fn use_login(&self, project_key: &str) -> Result<(), String> {
        let _lock = self.exclusive()?;
        let mut ledger = self.load()?;
        let mut changed = ledger.projects.remove(project_key).is_some();
        // A setup still under way must not switch the project later.
        for record in &mut ledger.apps {
            changed |= record.starts.remove(project_key).is_some();
        }
        if changed {
            self.save(&ledger)?;
        }
        Ok(())
    }

    fn new_token(
        &self,
        record: &AppRecord,
        repository: &str,
        use_: TokenUse,
    ) -> Result<String, GitHubError> {
        let missing = |message: &str| GitHubError {
            status: None,
            message: message.to_string(),
        };
        let credentials = self
            .credentials(record)
            .map_err(|message| missing(&message))?
            .ok_or_else(|| missing("the App's key is not on this computer"))?;
        let installation = self
            .github
            .repository_installation(&credentials, repository)?
            .filter(|installation| !installation.suspended)
            .ok_or_else(|| missing("the App is not installed on this repository"))?;
        self.github.token(
            &credentials,
            installation.id,
            Some(repository),
            &json!(use_.permissions()),
        )
    }

    fn saved_token(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self
            .keys
            .get(name)?
            .and_then(|saved| serde_json::from_str::<SavedToken>(&saved).ok())
            .filter(|saved| saved.until > self.now)
            .map(|saved| saved.token))
    }

    /// Forget the tokens of an App that is being removed (FR-042).
    fn forget_tokens(&self, record: &AppRecord) -> Result<(), String> {
        for repository in record.repositories.keys() {
            let uses = TokenUse::ALL.map(TokenUse::name);
            for use_ in uses.into_iter().chain([FORMER_TOKEN_USE]) {
                self.keys.delete(&token_name(record, repository, use_))?;
            }
        }
        Ok(())
    }

    fn credentials(&self, record: &AppRecord) -> Result<Option<AppCredentials>, String> {
        let Some(app) = &record.app else {
            return Ok(None);
        };
        Ok(self
            .keys
            .get(record.key_name())?
            .map(|private_key_pem| AppCredentials {
                app_id: app.app_id,
                private_key_pem,
            }))
    }

    /// The person chose to remove this App (FR-005, FR-041). Its projects go
    /// back to the person's login, as the warning said.
    pub fn remove(&self, record_id: &str) -> Result<(), String> {
        let _lock = self.exclusive()?;
        let mut ledger = self.load()?;
        let account = ledger
            .record_mut(record_id)
            .filter(|record| record.removal.is_none())
            .map(|record| (record.account.clone(), record.app.clone()))
            .ok_or("This App is not in use.")?;
        // Another computer must not find an App that is going away.
        if let (_, Some(app)) = &account {
            self.note(app, false);
        }
        let account = account.0;
        ledger.projects.retain(|_, project| {
            !super::owner_of(&project.repository).eq_ignore_ascii_case(&account)
        });
        request_removal(&mut ledger, record_id, self.now);
        self.save(&ledger)?;
        self.advance_locked(record_id)
    }

    /// Stop using the App on this computer (FR-048). The App, and the keys of
    /// the other computers, stay as they are.
    pub fn forget_key(&self, record_id: &str) -> Result<(), String> {
        let _lock = self.exclusive()?;
        let mut ledger = self.load()?;
        let record = ledger
            .record_mut(record_id)
            .filter(|record| record.removal.is_none() && record.app.is_some())
            .ok_or("This App is not in use.")?;
        self.forget_tokens(record)?;
        self.keys.delete(record.key_name())?;
        record.key = KeyState::Missing;
        record.key_fingerprint = None;
        record.write_stop = None;
        record.starts.clear();
        let account = record.account.clone();
        ledger.projects.retain(|_, project| {
            !super::owner_of(&project.repository).eq_ignore_ascii_case(&account)
        });
        self.save(&ledger)
    }

    fn due(&self, record: &AppRecord) -> bool {
        record.removal.as_ref().is_some_and(|removal| {
            removal.stage < RemovalStage::DeleteRegistration && removal.retry_at <= self.now
        })
    }

    /// Run the removals that are due.
    pub fn advance_due(&self) -> Result<(), String> {
        let _lock = self.exclusive()?;
        let due: Vec<_> = self
            .load()?
            .apps
            .iter()
            .filter(|record| self.due(record))
            .map(|record| record.record_id.clone())
            .collect();
        for record_id in due {
            self.advance_locked(&record_id)?;
        }
        Ok(())
    }

    /// Run the next steps of one removal now.
    pub fn advance(&self, record_id: &str) -> Result<(), String> {
        let _lock = self.exclusive()?;
        self.advance_locked(record_id)
    }

    fn advance_locked(&self, record_id: &str) -> Result<(), String> {
        loop {
            let mut ledger = self.load()?;
            let record = ledger
                .record_mut(record_id)
                .cloned()
                .ok_or("This App is no longer listed.")?;
            let Some(removal) = &record.removal else {
                return Err("This App is in use.".to_string());
            };
            match removal.stage {
                RemovalStage::Uninstall => match self.uninstall(&record, &mut ledger) {
                    Ok(Uninstalled::Confirmed) => {
                        ledger
                            .record_mut(record_id)
                            .expect("listed App")
                            .repositories
                            .clear();
                        let removal = removal_mut(&mut ledger, record_id);
                        removal.stage = RemovalStage::DeleteKey;
                        removal.installation_may_remain = false;
                        settle(removal);
                    }
                    Ok(Uninstalled::RegistrationGone) => {
                        self.keys.delete(record.key_name())?;
                        ledger.apps.retain(|record| record.record_id != record_id);
                        return self.save(&ledger);
                    }
                    Ok(Uninstalled::NoKey) => {
                        let removal = removal_mut(&mut ledger, record_id);
                        removal.stage = RemovalStage::DeleteRegistration;
                        removal.installation_may_remain = record.app.is_some();
                        settle(removal);
                    }
                    Err(error) => {
                        let removal = removal_mut(&mut ledger, record_id);
                        // GitHub refuses the key: nothing tells whether an
                        // installation is left.
                        removal.installation_may_remain = error.status == Some(401);
                        self.postpone(removal, error.to_string());
                        return self.save(&ledger);
                    }
                },
                RemovalStage::DeleteKey => {
                    let deleted = self
                        .keys
                        .delete(record.key_name())
                        .and_then(|()| self.keys.get(record.key_name()))
                        .and_then(|left| match left {
                            None => Ok(()),
                            Some(_) => Err("The App's key is still on this computer.".to_string()),
                        });
                    if let Err(error) = deleted {
                        self.postpone(removal_mut(&mut ledger, record_id), error);
                        return self.save(&ledger);
                    }
                    ledger.record_mut(record_id).expect("listed App").key = KeyState::None;
                    let removal = removal_mut(&mut ledger, record_id);
                    removal.stage = RemovalStage::DeleteRegistration;
                    settle(removal);
                }
                RemovalStage::DeleteRegistration | RemovalStage::Kept => return Ok(()),
            }
            self.save(&ledger)?;
        }
    }

    fn postpone(&self, removal: &mut AppRemoval, error: String) {
        let wait = RETRY_AFTER_SECS[(removal.attempts as usize).min(RETRY_AFTER_SECS.len() - 1)];
        removal.attempts = removal.attempts.saturating_add(1);
        removal.retry_at = self.now + wait;
        removal.error = Some(error);
    }

    /// Uninstall the App everywhere and see for ourselves that nothing is
    /// left. Before that, note the open Issues and pull requests it wrote.
    fn uninstall(
        &self,
        record: &AppRecord,
        ledger: &mut AppLedger,
    ) -> Result<Uninstalled, GitHubError> {
        let credentials = self
            .forget_tokens(record)
            .and_then(|()| self.credentials(record))
            .map_err(|message| GitHubError {
                status: None,
                message,
            })?;
        let (Some(credentials), Some(app)) = (credentials, &record.app) else {
            return Ok(Uninstalled::NoKey);
        };
        if !self.github.app_exists(&credentials)? {
            return Ok(Uninstalled::RegistrationGone);
        }
        let installations = self.github.installations(&credentials)?;
        // The note helps later; it must not keep an App installed for good.
        let note = record
            .removal
            .as_ref()
            .is_some_and(|removal| (removal.attempts as usize) < RETRY_AFTER_SECS.len());
        for installation in &installations {
            if note && !installation.suspended {
                match self.note_open_items(&credentials, installation, &app.slug, ledger) {
                    Err(error) if error.is_temporary() => return Err(error),
                    Err(error) => {
                        tracing::warn!(%error, "open items of a removed App were not noted");
                    }
                    Ok(()) => {}
                }
            }
            self.github.uninstall(&credentials, installation.id)?;
        }
        if !installations.is_empty() && !self.github.installations(&credentials)?.is_empty() {
            return Err(GitHubError {
                status: Some(202),
                message: "the App is still being uninstalled".to_string(),
            });
        }
        Ok(Uninstalled::Confirmed)
    }

    fn note_open_items(
        &self,
        credentials: &AppCredentials,
        installation: &Installation,
        slug: &str,
        ledger: &mut AppLedger,
    ) -> Result<(), GitHubError> {
        let level = |name: &str| installation.permissions.contains_key(name);
        if !level("issues") && !level("pull_requests") {
            return Ok(());
        }
        let mut permissions = json!({ "metadata": "read" });
        for name in ["issues", "pull_requests"] {
            if level(name) {
                permissions[name] = json!("read");
            }
        }
        let token = self
            .github
            .token(credentials, installation.id, None, &permissions)?;
        for repository in self.github.installation_repositories(&token)? {
            let numbers = self.github.open_items_by(&token, &repository, slug)?;
            if !numbers.is_empty() {
                ledger
                    .written_by_removed_apps
                    .entry(repository)
                    .or_default()
                    .extend(numbers);
            }
        }
        Ok(())
    }

    /// The person says that the registration is deleted.
    pub fn confirm_deleted(&self, record_id: &str) -> Result<(), String> {
        let _lock = self.exclusive()?;
        let mut ledger = self.load()?;
        let record = ledger
            .record_mut(record_id)
            .filter(|record| record.removal.is_some())
            .cloned()
            .ok_or("This App is not being removed.")?;
        // While the key is here, GitHub itself can answer.
        if let Some(credentials) = self.credentials(&record)? {
            if self.github.app_exists(&credentials) == Ok(true) {
                return Err(
                    "GitHub still has this App. Delete it on the page that gwt opens.".to_string(),
                );
            }
        }
        self.keys.delete(record.key_name())?;
        ledger.apps.retain(|record| record.record_id != record_id);
        self.save(&ledger)
    }

    /// The person keeps the registration.
    pub fn keep_registration(&self, record_id: &str) -> Result<(), String> {
        let _lock = self.exclusive()?;
        let mut ledger = self.load()?;
        let record = ledger
            .record_mut(record_id)
            .filter(|record| super::can_keep(record))
            .ok_or("The App can be kept only after it is uninstalled and its key is deleted.")?;
        record.removal.as_mut().expect("checked removal").stage = RemovalStage::Kept;
        self.save(&ledger)
    }
}

enum Uninstalled {
    /// GitHub lists no installation.
    Confirmed,
    /// The registration is gone, and every installation with it.
    RegistrationGone,
    /// gwt has no key to act with.
    NoKey,
}

fn request_removal(ledger: &mut AppLedger, record_id: &str, now: u64) {
    if let Some(record) = ledger.record_mut(record_id) {
        record.pending = None;
        // `repositories` stays: it tells which tokens to forget.
        record.removal.get_or_insert(AppRemoval {
            stage: RemovalStage::Uninstall,
            requested_at: now,
            attempts: 0,
            retry_at: 0,
            error: None,
            installation_may_remain: false,
        });
    }
}

fn removal_mut<'a>(ledger: &'a mut AppLedger, record_id: &str) -> &'a mut AppRemoval {
    ledger
        .record_mut(record_id)
        .and_then(|record| record.removal.as_mut())
        .expect("listed removal")
}

fn settle(removal: &mut AppRemoval) {
    removal.attempts = 0;
    removal.retry_at = 0;
    removal.error = None;
}

fn missing_permissions(installation: &Installation) -> Vec<String> {
    let has = |name: &str, level: &str| {
        installation
            .permissions
            .get(name)
            .is_some_and(|granted| granted == level || granted == "write" || granted == "admin")
    };
    app_permissions()
        .into_iter()
        .filter(|(name, level)| !has(name, level))
        .map(|(name, _)| name.to_string())
        .collect()
}

/// `owner` of `owner/name`, or an account by itself. Both parts end up in
/// GitHub addresses.
fn account_of(repository: &str) -> Result<&str, String> {
    let valid = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    };
    let (owner, name) = repository.split_once('/').unwrap_or((repository, "-"));
    if valid(owner) && valid(name) {
        Ok(owner)
    } else {
        Err(NO_REPOSITORY.to_string())
    }
}

fn is_code(code: &str) -> bool {
    (8..=256).contains(&code.len())
        && code
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
}

fn new_record(record_id: &str, account: &str, organization: bool, repository: &str) -> AppRecord {
    let repository = if has_name(repository) { repository } else { "" };
    AppRecord {
        record_id: record_id.to_string(),
        account: account.to_string(),
        organization,
        repository: repository.to_string(),
        proposed_name: String::new(),
        pending: None,
        app: None,
        key: KeyState::None,
        key_fingerprint: None,
        noted: false,
        bot_user_id: None,
        repositories: Default::default(),
        starts: Default::default(),
        write_stop: None,
        removal: None,
    }
}

fn start_with(ledger: &mut AppLedger, record_id: &str, project: &str, repository: &str) {
    if !ledger.projects.contains_key(project) {
        if let Some(record) = ledger.record_mut(record_id) {
            record
                .starts
                .insert(project.to_string(), repository.to_string());
        }
    }
}

fn manifest(name: &str) -> Value {
    json!({
        "name": name,
        "url": HOMEPAGE,
        "description": "gwt writes Issues, pull requests, comments and commits with this App.",
        "public": false,
        // GitHub wants an address even for a webhook that is off.
        "hook_attributes": { "url": HOMEPAGE, "active": false },
        "default_events": [],
        "default_permissions": app_permissions(),
    })
}

/// Names to try, in this order. The last one is unique for practical purposes.
pub(crate) fn proposed_names(account: &str) -> [String; 2] {
    let fit = |tail: &str| {
        let room = APP_NAME_MAX - "gwt-".len() - tail.len();
        let account = &account[..account.len().min(room)];
        format!("gwt-{}{tail}", account.trim_matches('-'))
    };
    let random = uuid::Uuid::new_v4().simple().to_string();
    [fit(""), fit(&format!("-{}", &random[..8]))]
}

fn sha256(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

/// Compare without stopping at the first difference.
fn same(left: &str, right: &str) -> bool {
    left.len() == right.len()
        && left
            .bytes()
            .zip(right.bytes())
            .fold(0, |difference, (left, right)| difference | (left ^ right))
            == 0
}

pub(crate) fn random_value() -> Result<String, String> {
    use base64::Engine as _;
    let mut bytes = [0; 32];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes)
        .map_err(|_| "This computer gave no random value.".to_string())?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

/// Where the record is, for the worker.
pub(crate) fn path_or_default(path: Option<&Path>) -> PathBuf {
    path.map_or_else(super::ledger_path, Path::to_path_buf)
}
