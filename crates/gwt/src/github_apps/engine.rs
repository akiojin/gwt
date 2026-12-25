//! Setting an App up and clearing it away. Every step is recorded before the
//! next one starts, so a restart continues where the last run stopped.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use gwt_core::operation_deadline::NamedFileLock;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::{
    github::{AppCredentials, GitHubApps, GitHubError, Installation},
    install_url,
    keys::SecretStore,
    load, save, AppHolder, AppLedger, AppRecord, AppRemoval, KeyState, PendingRegistration,
    RegisteredApp, RemovalStage, RepositoryCheck, SetupStatus, APP_NAME_MAX,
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
}

/// Where the person continues after [`Engine::begin`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NextStep {
    /// Open GitHub's registration page.
    Register(RegistrationForm),
    /// The App exists; open this GitHub page.
    Open { url: String },
    /// Nothing is left to do.
    Ready,
}

/// FR-015: gwt cannot sign as an App.
pub(super) const SIGNATURES_REQUIRED: &str =
    "This repository accepts only signed commits, which an agent's GitHub App cannot make.";
/// How long a token is used. GitHub ends it after an hour.
const TOKEN_USED_SECS: u64 = 50 * 60;
/// Waiting time after GitHub gave no token.
const TOKEN_RETRY_SECS: u64 = 60;

/// What a token is for. Each use gets only the permissions it needs (FR-008).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenUse {
    /// Issues, pull requests, comments and CI, through gwt's own commands.
    Operate,
    /// `git push`.
    Push,
    /// The agent's own `gh`, which can only read.
    Read,
    /// One agent's Board post. Only gwtd asks for it (FR-007).
    Discuss,
}

impl TokenUse {
    const ALL: [Self; 4] = [Self::Operate, Self::Push, Self::Read, Self::Discuss];

    pub fn permissions(
        self,
        holder: &AppHolder,
    ) -> std::collections::BTreeMap<&'static str, &'static str> {
        holder
            .permissions()
            .into_iter()
            .filter(|(name, _)| match self {
                // Only gwtd writes Discussions (FR-007).
                Self::Operate => *name != "discussions" || *holder == AppHolder::Gwtd,
                Self::Push => ["contents", "metadata", "workflows"].contains(name),
                Self::Discuss => ["discussions", "metadata"].contains(name),
                // GitHub has no read level for changing CI definitions.
                Self::Read => *name != "workflows",
            })
            .map(|(name, level)| (name, if self == Self::Read { "read" } else { level }))
            .collect()
    }

    fn name(self) -> &'static str {
        match self {
            Self::Operate => "operate",
            Self::Push => "push",
            Self::Read => "read",
            Self::Discuss => "discuss",
        }
    }
}

/// A token as the credential store holds it.
#[derive(serde::Serialize, serde::Deserialize)]
struct SavedToken {
    token: String,
    until: u64,
}

fn token_name(record: &AppRecord, repository: &str, use_: TokenUse) -> String {
    let repository = sha256(&repository.to_ascii_lowercase());
    format!(
        "{}-{}-{}",
        record.key_name(),
        use_.name(),
        &repository[..16]
    )
}

fn no_token(label: &str, reason: &str) -> String {
    format!(
        "Nothing was written to GitHub as {label}: {}. gwt does not use your own login instead.",
        reason.trim_end_matches('.')
    )
}

pub struct Engine<'a> {
    pub ledger_path: PathBuf,
    pub keys: &'a dyn SecretStore,
    pub github: GitHubApps,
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

    /// Start or continue the setup of `holder`'s App for `repository`.
    pub fn begin(
        &self,
        holder: &AppHolder,
        label: &str,
        repository: &str,
    ) -> Result<NextStep, String> {
        let account = repository_account(repository)?;
        let _lock = self.exclusive()?;
        let mut ledger = self.load()?;
        if let Some(record) = ledger.active(holder) {
            match record.status(repository, self.now) {
                SetupStatus::Ready | SetupStatus::WriteStopped => return Ok(NextStep::Ready),
                status @ (SetupStatus::NotInstalled | SetupStatus::PermissionsMissing) => {
                    if let Some(url) = record.repair_url(status) {
                        return Ok(NextStep::Open { url });
                    }
                }
                // This App cannot be repaired. It is cleared away like the
                // App of a deleted agent, and a new one takes its place.
                SetupStatus::KeyMissing | SetupStatus::WrongAccount => {
                    let record_id = record.record_id.clone();
                    request_removal(&mut ledger, &record_id, self.now);
                }
                SetupStatus::NotCreated | SetupStatus::Waiting | SetupStatus::NotReturned => {}
            }
        }
        // Without a place for the key, the App would be useless on GitHub.
        self.keys.probe()?;
        let organization = self
            .github
            .is_organization(account)
            .map_err(|error| error.to_string())?;
        let name = self.free_name(label, account);
        let state = random_value()?;
        let pending = PendingRegistration {
            state_sha256: sha256(&state),
            started_at: self.now,
        };
        let record_id = match ledger.active(holder).map(|record| record.record_id.clone()) {
            Some(record_id) => record_id,
            None => {
                let record_id = uuid::Uuid::new_v4().to_string();
                ledger.apps.push(AppRecord {
                    record_id: record_id.clone(),
                    holder: holder.clone(),
                    label: String::new(),
                    account: String::new(),
                    organization,
                    repository: String::new(),
                    proposed_name: String::new(),
                    pending: None,
                    app: None,
                    key: KeyState::None,
                    bot_user_id: None,
                    repositories: Default::default(),
                    write_stop: None,
                    removal: None,
                });
                record_id
            }
        };
        let record = ledger.record_mut(&record_id).expect("active record");
        record.label = label.to_string();
        record.account = account.to_string();
        record.organization = organization;
        record.repository = repository.to_string();
        record.proposed_name = name.clone();
        // An earlier page of the same agent can no longer return.
        record.pending = Some(pending);
        self.save(&ledger)?;
        Ok(NextStep::Register(RegistrationForm {
            record_id,
            action: if organization {
                format!("https://github.com/organizations/{account}/settings/apps/new")
            } else {
                "https://github.com/settings/apps/new".to_string()
            },
            state,
            manifest: manifest(holder, label, &name),
        }))
    }

    /// The first proposed name nobody uses, or the unique one when GitHub did
    /// not say. The person can still change the name on GitHub.
    fn free_name(&self, label: &str, account: &str) -> String {
        let [first, second, last] = proposed_names(label, account);
        for name in [&first, &second] {
            match self.github.name_is_taken(name) {
                Ok(true) => continue,
                Ok(false) => return name.clone(),
                Err(_) => break,
            }
        }
        last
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
        ledger.record_mut(&record_id).expect("saved record").key = KeyState::Stored;
        self.save(&ledger)?;
        if !account_matches {
            return Err(
                "The App was registered under another account than the repository's owner. \
                 Sign in to GitHub as the owner and set it up again from gwt."
                    .to_string(),
            );
        }
        Ok(NextStep::Open {
            url: install_url(&slug),
        })
    }

    /// Ask GitHub whether the App can write to `repository`.
    pub fn check(&self, record_id: &str, repository: Option<&str>) -> Result<(), String> {
        let _lock = self.exclusive()?;
        let mut ledger = self.load()?;
        let record = ledger
            .record_mut(record_id)
            .filter(|record| record.removal.is_none())
            .ok_or("This App is not in use.")?;
        let repository = repository.unwrap_or(&record.repository).to_string();
        repository_account(&repository)?;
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
        let slug = record.app.as_ref().expect("checked App").slug.clone();
        let installation = self
            .github
            .repository_installation(&credentials, &repository)
            .map_err(|error| error.to_string())?;
        let check = match &installation {
            Some(installation) if !installation.suspended => RepositoryCheck {
                installed: true,
                missing_permissions: missing_permissions(&record.holder, installation),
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

    /// A token of `holder`'s App for `repository`, for one kind of use. The
    /// same token serves for 50 minutes, so an agent asks GitHub for at most
    /// one in that time (NF-001).
    pub fn token(
        &self,
        holder: &AppHolder,
        repository: &str,
        use_: TokenUse,
    ) -> Result<String, String> {
        let usable = |ledger: &AppLedger| {
            let record = ledger
                .active(holder)
                .ok_or_else(|| no_token(holder.default_label(), "it has no GitHub App"))?;
            match record.status(repository, self.now) {
                SetupStatus::Ready => {}
                SetupStatus::WriteStopped => {
                    let stop = record.write_stop.as_ref().expect("stopped App");
                    if stop.retry_at > self.now {
                        let wait = (stop.retry_at - self.now).div_ceil(60);
                        return Err(no_token(
                            &record.label,
                            &format!("{} gwt tries again in {wait} min", stop.reason),
                        ));
                    }
                }
                _ => {
                    return Err(no_token(
                        &record.label,
                        "its GitHub App is not ready for this repository",
                    ))
                }
            }
            Ok(record.clone())
        };
        let name = |record: &AppRecord| token_name(record, repository, use_);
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
                Err(no_token(&record.label, &reason))
            }
        }
    }

    /// Let the project write with one identity for each agent (FR-029).
    /// GitHub confirms every one of `holders` first; nobody is switched alone.
    pub fn separate(
        &self,
        project_key: &str,
        repository: &str,
        holders: &[(AppHolder, String)],
    ) -> Result<(), String> {
        repository_account(repository)?;
        let mut missing = Vec::new();
        for (holder, label) in holders {
            let record_id = self
                .load()?
                .active(holder)
                .map(|record| record.record_id.clone());
            if let Some(record_id) = &record_id {
                self.check(record_id, Some(repository))?;
            }
            let ready = self
                .load()?
                .active(holder)
                .is_some_and(|record| record.status(repository, self.now) == SetupStatus::Ready);
            if !ready {
                missing.push(label.as_str());
            }
        }
        if !missing.is_empty() || holders.is_empty() {
            return Err(format!(
                "Not everyone has a working GitHub App for this repository yet: {}.",
                missing.join(", ")
            ));
        }
        let token = self.token(&AppHolder::Gwtd, repository, TokenUse::Operate)?;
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
            super::SeparatedProject {
                repository: repository.to_string(),
            },
        );
        self.save(&ledger)
    }

    /// Let the project write with the person's login again (FR-031). Needs
    /// nothing from GitHub, so it works whatever is broken.
    pub fn rejoin(&self, project_key: &str) -> Result<(), String> {
        let _lock = self.exclusive()?;
        let mut ledger = self.load()?;
        if ledger.projects.remove(project_key).is_some() {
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
            &json!(use_.permissions(&record.holder)),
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
            for use_ in TokenUse::ALL {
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

    /// Start clearing away the Apps of agents that are no longer in
    /// `members`. Returns whether any App waits for its next step.
    pub fn remove_absent(&self, members: &BTreeSet<String>) -> Result<bool, String> {
        let _lock = self.exclusive()?;
        let mut ledger = self.load()?;
        let absent: Vec<_> = ledger
            .apps
            .iter()
            .filter(|record| record.removal.is_none())
            .filter(|record| match &record.holder {
                AppHolder::Member { member_id } => !members.contains(member_id),
                AppHolder::Pm | AppHolder::Gwtd => false,
            })
            .map(|record| record.record_id.clone())
            .collect();
        for record_id in &absent {
            request_removal(&mut ledger, record_id, self.now);
        }
        if !absent.is_empty() {
            self.save(&ledger)?;
        }
        Ok(ledger.apps.iter().any(|record| self.due(record)))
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

fn missing_permissions(holder: &AppHolder, installation: &Installation) -> Vec<String> {
    let has = |name: &str, level: &str| {
        installation
            .permissions
            .get(name)
            .is_some_and(|granted| granted == level || granted == "write" || granted == "admin")
    };
    holder
        .permissions()
        .into_iter()
        .filter(|(name, level)| !has(name, level))
        .map(|(name, _)| name.to_string())
        .collect()
}

/// `owner` of `owner/name`. Both parts end up in GitHub addresses.
fn repository_account(repository: &str) -> Result<&str, String> {
    let valid = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    };
    match repository.split_once('/') {
        Some((owner, name)) if valid(owner) && valid(name) => Ok(owner),
        _ => Err("The project has no GitHub repository.".to_string()),
    }
}

fn is_code(code: &str) -> bool {
    (8..=256).contains(&code.len())
        && code
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
}

fn manifest(holder: &AppHolder, label: &str, name: &str) -> Value {
    let description = match holder {
        AppHolder::Member { .. } => format!("gwt agent: {label}"),
        AppHolder::Pm => "gwt Project Manager".to_string(),
        AppHolder::Gwtd => "gwt background work".to_string(),
    };
    json!({
        "name": name,
        "url": HOMEPAGE,
        "description": description,
        "public": false,
        // GitHub wants an address even for a webhook that is off.
        "hook_attributes": { "url": HOMEPAGE, "active": false },
        "default_events": [],
        "default_permissions": holder.permissions(),
    })
}

/// Names to try, in this order. The last one is unique for practical purposes.
pub(crate) fn proposed_names(label: &str, account: &str) -> [String; 3] {
    let words = |text: &str| {
        text.to_ascii_lowercase()
            .split(|letter: char| !letter.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join("-")
    };
    let base = match words(label) {
        base if base.is_empty() => "agent".to_string(),
        base => base,
    };
    let fit = |tail: String| {
        let room = APP_NAME_MAX.saturating_sub(tail.len());
        let head = base[..base.len().min(room)].trim_end_matches('-');
        let name = format!("{head}{tail}");
        name[..name.len().min(APP_NAME_MAX)]
            .trim_matches('-')
            .to_string()
    };
    let random = uuid::Uuid::new_v4().simple().to_string();
    [
        fit("-gwt".to_string()),
        // An account name of up to 39 letters leaves room for the agent's.
        fit(format!(
            "-gwt-{}",
            words(account).chars().take(16).collect::<String>()
        )),
        fit(format!("-gwt-{}", &random[..8])),
    ]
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
