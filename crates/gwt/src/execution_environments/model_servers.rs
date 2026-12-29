//! Where a tool can work in place of its maker's service: local models, which
//! are servers with an address of their own, and other companies whose API key
//! the person has (tools-and-accounts FR-015 to FR-018 and FR-034,
//! runtime-environment-model FR-035). gwt starts work with a local model only
//! when the person chooses it. A key of another company takes work by itself,
//! one that is billed for each use only after the person agreed to that
//! (tools-and-accounts FR-040 and FR-041).
//!
//! The file keeps the address or the company, the models and the last four characters of a
//! key. The key itself is only in the credential store of the OS, and no
//! value this module returns or logs carries it.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use gwt_agent::{
    model_connection::{self, form_for, ApiForm, LaunchSecret, ModelService, OtherCompany},
    AgentId, LaunchConfig,
};
use gwt_ai::{
    list_company_models, listed_models, look_at_endpoint, ApiFormat, EndpointAddress,
    EndpointProblem,
};
use gwt_core::usage::zai::{self, KeyPlan};
use serde::{Deserialize, Serialize};

use crate::github_apps::keys::SecretStore;

const SCHEMA_VERSION: u32 = 1;
/// Tells a server from an account of a maker wherever only the id is known,
/// also after the server is deleted.
pub(crate) const ID_PREFIX: &str = "model-server-";

/// Whether the id is that of a local model or of a key of another company.
pub(crate) fn is_server(id: &str) -> bool {
    id.starts_with(ID_PREFIX)
}

/// How the use of a key of another company is paid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Billing {
    /// A monthly plan with limits, as with the sign-in of a tool.
    Plan,
    /// Each use costs money.
    PerUse,
}

/// One saved server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelServer {
    pub id: String,
    pub name: String,
    /// Without a trailing `/v1`. Empty for a company, whose addresses gwt
    /// knows.
    #[serde(default)]
    pub address: String,
    /// The [`OtherCompany`] it belongs to, `None` for a local model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub company: Option<String>,
    /// The end of the saved key, to tell keys apart. `Some` means there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_end: Option<String>,
    /// The model the person chose or typed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The models the server listed last, `None` when it lists none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<String>>,
    /// The API formats it spoke then. Always empty for a company, so that a
    /// gwt which does not know companies starts nothing with the key.
    #[serde(default)]
    pub formats: Vec<ApiFormat>,
    /// How its use is paid, for a company. `None` while nothing said so, as
    /// with a key from before gwt kept this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing: Option<Billing>,
    /// The person saw that each use costs money, and lets gwt use it by itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paid_use_allowed: bool,
    /// When the person last did something for the key: entered it, allowed its
    /// cost, or read its models. What its company refused before is over then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_at: Option<String>,
}

impl ModelServer {
    /// The tools that can use this server as it is. gwt translates no format
    /// into another.
    pub fn tools(&self) -> Vec<&'static str> {
        match &self.company {
            Some(_) => self.other_company().map_or_else(Vec::new, tools_of),
            None => tools_for(&self.formats),
        }
    }

    /// The company it belongs to, as far as this gwt knows it.
    pub fn other_company(&self) -> Option<OtherCompany> {
        self.company.as_deref().and_then(OtherCompany::from_id)
    }

    /// Whether each use may cost money: a key that nobody knows more about
    /// counts as one that does.
    pub fn is_billed_by_use(&self) -> bool {
        self.company.is_some() && self.billing != Some(Billing::Plan)
    }

    /// Whether gwt may start work with it by itself. A key that is billed for
    /// each use waits until the person says so: one added while gwt used such
    /// keys only on request must not start to cost money with an update.
    pub fn takes_work_by_itself(&self) -> bool {
        self.other_company().is_some() && !self.waits_for_a_yes()
    }

    /// Whether it is left out only because nobody agreed to pay for each use.
    pub fn waits_for_a_yes(&self) -> bool {
        self.is_billed_by_use() && !self.paid_use_allowed
    }

    pub fn has_given_name(&self) -> bool {
        self.name != self.own_name()
    }

    /// What gwt calls it until the person names it.
    fn own_name(&self) -> String {
        match self.other_company() {
            Some(company) => format!(
                "{} …{}",
                company.name(),
                self.key_end.as_deref().unwrap_or_default()
            ),
            None => host_of(&self.address),
        }
    }

    /// Points one launch at it. The secret belongs in the environment of the
    /// process and nowhere else.
    pub(crate) fn connect(
        &self,
        config: &mut LaunchConfig,
        key: Option<&str>,
    ) -> std::result::Result<Option<LaunchSecret>, String> {
        let forms: Vec<_> = self.formats.iter().map(form).collect();
        let service = match (&self.company, self.other_company()) {
            (_, Some(company)) => ModelService::Company(company),
            (Some(_), None) => return Err(NotReady::NoTool.to_string()),
            (None, None) => ModelService::Server {
                url: &self.address,
                forms: &forms,
            },
        };
        // Work of a level comes with the listed model that is of that level.
        // Anything else runs on the one the person chose.
        let asked = config.model.clone().filter(|asked| {
            self.company.is_some() && self.models.iter().flatten().any(|listed| listed == asked)
        });
        let model = asked.or(self.model.clone()).unwrap_or_default();
        model_connection::connect(config, &service, key, &model)
    }

    /// Why gwt does not start work with it by itself, or `None` when it can.
    pub fn not_ready(&self) -> Option<NotReady> {
        let Some(model) = &self.model else {
            return Some(NotReady::NoModel);
        };
        if self
            .models
            .as_ref()
            .is_some_and(|models| !models.contains(model))
        {
            return Some(match self.company {
                Some(_) => NotReady::ModelGoneAtCompany,
                None => NotReady::ModelGone,
            });
        }
        self.tools().is_empty().then_some(NotReady::NoTool)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NotReady {
    NoModel,
    /// The server no longer lists the chosen model. The choice stays.
    ModelGone,
    ModelGoneAtCompany,
    NoTool,
}

impl std::fmt::Display for NotReady {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::NoModel => "Choose a model for this account first.",
            Self::ModelGone => {
                "The server no longer lists the chosen model. Choose another one or start it there."
            }
            Self::ModelGoneAtCompany => {
                "The company no longer lists the chosen model. Choose another one."
            }
            Self::NoTool => "This server does not speak an API that a tool of gwt can use.",
        })
    }
}

/// The tools that can be started on a server which speaks one of `formats`.
pub fn tools_for(formats: &[ApiFormat]) -> Vec<&'static str> {
    let forms: Vec<_> = formats.iter().map(form).collect();
    tools_with(&ModelService::Server {
        url: "",
        forms: &forms,
    })
}

/// The tools that can be started with a key of `company`.
pub fn tools_of(company: OtherCompany) -> Vec<&'static str> {
    tools_with(&ModelService::Company(company))
}

fn tools_with(service: &ModelService<'_>) -> Vec<&'static str> {
    [
        (AgentId::ClaudeCode, "claude"),
        (AgentId::Codex, "codex"),
        (AgentId::QwenCode, "qwen"),
    ]
    .into_iter()
    .filter_map(|(tool, name)| form_for(&tool, service).is_ok().then_some(name))
    .collect()
}

pub(crate) fn form(format: &ApiFormat) -> ApiForm {
    match format {
        ApiFormat::AnthropicMessages => ApiForm::Messages,
        ApiFormat::Responses => ApiForm::Responses,
        ApiFormat::ChatCompletions => ApiForm::ChatCompletions,
    }
}

/// Why a request about a server was refused.
#[derive(Debug, thiserror::Error)]
pub enum ModelServerError {
    #[error(transparent)]
    Server(#[from] EndpointProblem),
    /// The credential store could not keep, read or remove the key.
    #[error("{0}")]
    KeyStore(String),
    #[error("This account is no longer registered.")]
    Unknown,
    #[error("This key is already added as {0}.")]
    Added(String),
    #[error("This version of gwt cannot use a key of this company.")]
    Unsupported,
    #[error("Enter a name for the model.")]
    ModelName,
    #[error("gwt could not tell how {0} bills this key. Choose whether it belongs to a plan.")]
    BillingUnknown(&'static str),
    #[error("The local models and the keys of other companies could not be saved or read: {0}")]
    Io(#[from] io::Error),
}

type Result<T> = std::result::Result<T, ModelServerError>;

/// Where the models are.
#[derive(Debug, Clone, Copy)]
pub enum Place<'a> {
    /// The address of a server the person typed.
    Address(&'a str),
    Company(OtherCompany),
}

/// What the person enters to add a server or a key of a company.
pub struct NewModelServer<'a> {
    pub place: Place<'a>,
    /// gwt names it when it is empty.
    pub name: &'a str,
    /// Not needed by a server that asks for none.
    pub key: Option<&'a str>,
    pub model: Option<&'a str>,
    /// How the screen told the person that the key is paid, or what the person
    /// chose there. Only [`Billing::PerUse`] is their word that gwt may use it
    /// although each use costs money.
    pub billing: Option<Billing>,
}

/// What a server or a company offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    /// `None` when it lists none.
    pub models: Option<Vec<String>>,
    pub formats: Vec<ApiFormat>,
    /// `None` for a server, and for a company that does not say it.
    pub billing: Option<Billing>,
}

/// Looks at a server or a company without saving anything, for the choice of
/// a model.
pub fn look(place: Place<'_>, key: Option<&str>) -> Result<Look> {
    Ok(match place {
        Place::Address(address) => {
            let look = look_at_endpoint(&EndpointAddress::parse(address)?, key)?;
            Look {
                models: look.models,
                formats: look.formats,
                billing: None,
            }
        }
        Place::Company(company) => {
            let key = key.unwrap_or_default();
            Look {
                models: list_company_models(&models_url(company), key)?
                    .filter(|models| !models.is_empty()),
                formats: Vec::new(),
                billing: billing_of(company, key),
            }
        }
    })
}

/// How a key the company accepts is paid, or `None` when that is not clear.
/// Only Z.ai has plans whose keys these tools can use.
fn billing_of(company: OtherCompany, key: &str) -> Option<Billing> {
    if company != OtherCompany::ZAi {
        return Some(Billing::PerUse);
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    billing_in(&runtime.block_on(zai::ask(&quota_url(), key)))
}

fn billing_in(plan: &KeyPlan) -> Option<Billing> {
    match plan {
        KeyPlan::Plan { .. } => Some(Billing::Plan),
        KeyPlan::NoPlan => Some(Billing::PerUse),
        KeyPlan::Unclear(_) => None,
    }
}

#[cfg(test)]
thread_local! {
    /// Stands in for the address where Z.ai says what is left of a plan.
    pub(crate) static QUOTA_URL: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// Where Z.ai says what is left of a plan.
pub(crate) fn quota_url() -> String {
    #[cfg(test)]
    if let Some(url) = QUOTA_URL.with_borrow(Clone::clone) {
        return url;
    }
    zai::QUOTA_URL.to_owned()
}

fn models_url(company: OtherCompany) -> String {
    #[cfg(test)]
    if let Some(url) = tests::MODELS_URL.with_borrow(Clone::clone) {
        return url;
    }
    company.models_url().to_owned()
}

/// Whether a key would go to another computer without encryption.
pub fn sends_in_clear(address: &str) -> bool {
    EndpointAddress::parse(address).is_ok_and(|address| address.sends_in_clear())
}

/// Saves a server that answers. Its key goes to `keys` first, so that no
/// saved row claims a key that is not there.
pub fn add(keys: &dyn SecretStore, new: &NewModelServer<'_>) -> Result<ModelServer> {
    let key = given(new.key);
    let model = given(new.model).map(str::to_owned);
    let (address, company) = match new.place {
        Place::Address(address) => (EndpointAddress::parse(address)?.root().to_owned(), None),
        Place::Company(company) => (String::new(), Some(company.id().to_owned())),
    };
    let look = look(new.place, key)?;
    let billing = match new.place {
        Place::Address(_) => None,
        Place::Company(company) => Some(
            look.billing
                .or(new.billing)
                .ok_or(ModelServerError::BillingUnknown(company.name()))?,
        ),
    };
    let key_end = key.map(end_of);
    if company.is_some() {
        for saved in list()? {
            if saved.company == company
                && saved.key_end == key_end
                && key_of(keys, &saved).is_ok_and(|saved| saved.as_deref() == key)
            {
                return Err(ModelServerError::Added(saved.name));
            }
        }
    }
    let mut server = ModelServer {
        id: format!("{ID_PREFIX}{}", uuid::Uuid::new_v4()),
        name: String::new(),
        address,
        company,
        key_end,
        model,
        models: None,
        formats: Vec::new(),
        billing: None,
        paid_use_allowed: agreed_to_pay_by_use(billing, new.billing),
        changed_at: Some(now()),
    };
    server.name = given(Some(new.name)).map_or_else(|| server.own_name(), str::to_owned);
    take(&mut server, look);
    server.billing = billing;
    if let Some(key) = key {
        keys.put(&server.id, key)
            .map_err(ModelServerError::KeyStore)?;
    }
    let saved = change(|servers| {
        servers.push(server.clone());
        Ok(server.clone())
    });
    if saved.is_err() && key.is_some() {
        // Nothing refers to the key now.
        let _ = keys.delete(&server.id);
    }
    saved
}

/// Whether the person was told that each use of the key costs money.
fn agreed_to_pay_by_use(billing: Option<Billing>, told: Option<Billing>) -> bool {
    billing == Some(Billing::PerUse) && told == Some(Billing::PerUse)
}

fn host_of(root: &str) -> String {
    root.split("://").nth(1).unwrap_or(root).to_owned()
}

/// Every saved server, in the order they were added.
pub fn list() -> Result<Vec<ModelServer>> {
    Ok(load()?.servers)
}

/// Whether work of `project` may run on `server` now. An account that is
/// turned off starts nothing, also no earlier work. A project that uses only
/// the accounts chosen for it sends nothing to a company whose key is not one
/// of them (tools-and-accounts FR-021, FR-031, FR-034).
pub(crate) fn allowed(
    server: &ModelServer,
    project: Option<&Path>,
) -> std::result::Result<(), String> {
    let store =
        super::load().map_err(|error| format!("Could not read which accounts are on: {error}"))?;
    if store.accounts_off.contains(&server.id) {
        return Err("This account is turned off. Turn it on in gwt's settings to use it.".into());
    }
    let (Some(_), Some(root)) = (&server.company, project) else {
        return Ok(());
    };
    let prefs = crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(root))
        .map_err(|error| format!("Could not read which accounts this project uses: {error}"))?;
    if prefs.uses_sign_in(&server.id) {
        return Ok(());
    }
    Err(
        "This project uses only the accounts chosen in its settings, and this is not one of them."
            .into(),
    )
}

/// What a person can choose when starting work of `project` by hand: every
/// one that is ready and may be used there.
pub fn launch_accounts(
    project: &Path,
) -> io::Result<Vec<crate::launch_wizard::LaunchWizardAccount>> {
    let servers = list().map_err(|error| io::Error::other(error.to_string()))?;
    Ok(servers
        .into_iter()
        .filter(|server| server.not_ready().is_none() && allowed(server, Some(project)).is_ok())
        .map(|server| crate::launch_wizard::LaunchWizardAccount {
            tools: server.tools(),
            name: match server.company {
                Some(_) => server.name,
                None => format!("Local model {}", server.name),
            },
            model: server.model.unwrap_or_default(),
            id: server.id,
        })
        .collect())
}

/// Reads the list of models and the formats again. A chosen model stays, also
/// when the server no longer lists it.
pub fn refresh(keys: &dyn SecretStore, id: &str) -> Result<ModelServer> {
    let server = one(id)?;
    let key = key_of(keys, &server)?;
    let look = look(place_of(&server)?, key.as_deref())?;
    edit(id, |server| {
        server.changed_at = Some(now());
        take(server, look);
    })
}

/// Adds or replaces the key, or removes it with `None`. The server has to
/// accept the change before the earlier key goes.
pub fn set_key(keys: &dyn SecretStore, id: &str, key: Option<&str>) -> Result<ModelServer> {
    let server = one(id)?;
    let key = given(key);
    let look = look(place_of(&server)?, key)?;
    // A key that is gone from the store is what a new one replaces.
    let before = key_of(keys, &server).ok().flatten();
    match key {
        Some(key) => keys.put(id, key),
        None if server.key_end.is_some() => keys.delete(id),
        None => Ok(()),
    }
    .map_err(ModelServerError::KeyStore)?;
    let saved = edit(id, |server| {
        let named = server.has_given_name();
        server.key_end = key.map(end_of);
        if !named {
            server.name = server.own_name();
        }
        // The new key may be paid in another way. Only a yes that was given
        // for paying by use goes on.
        server.paid_use_allowed &= server.billing == Some(Billing::PerUse);
        server.billing = None;
        server.changed_at = Some(now());
        take(server, look);
    });
    if saved.is_err() {
        // The row still speaks of the earlier key.
        let _ = match &before {
            Some(before) => keys.put(id, before),
            None => keys.delete(id),
        };
    }
    saved
}

/// Chooses the model, from the list or typed.
pub fn choose_model(id: &str, model: &str) -> Result<ModelServer> {
    let model = given(Some(model)).ok_or(ModelServerError::ModelName)?;
    edit(id, |server| server.model = Some(model.to_owned()))
}

/// The person turned a key on that waited because each use costs money.
pub fn allow_paid_use(id: &str) -> Result<ModelServer> {
    edit(id, |server| {
        server.paid_use_allowed = server.is_billed_by_use();
        server.changed_at = Some(now());
    })
}

fn now() -> String {
    gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_millis()
}

/// Keeps how a key is paid once the company said so. `asked` is the server as
/// it was then: the answer says nothing about a key that replaced its own.
pub(crate) fn note_billing(asked: &ModelServer, plan: &KeyPlan) -> Result<()> {
    let Some(billing) = billing_in(plan) else {
        return Ok(());
    };
    let same_key = |server: &ModelServer| {
        (&server.key_end, &server.changed_at) == (&asked.key_end, &asked.changed_at)
    };
    let saved = one(&asked.id)?;
    if saved.billing == Some(billing) || !same_key(&saved) {
        return Ok(());
    }
    edit(&asked.id, |server| {
        if same_key(server) {
            server.billing = Some(billing);
        }
    })
    .map(|_| ())
}

/// Names the server; an empty name is the one gwt gave it.
pub fn rename(id: &str, name: &str) -> Result<ModelServer> {
    edit(id, |server| {
        server.name = given(Some(name)).map_or_else(|| server.own_name(), str::to_owned);
    })
}

/// Forgets the server and its key. The key goes first: a key without a row
/// could no longer be found.
pub fn delete(keys: &dyn SecretStore, id: &str) -> Result<()> {
    if one(id)?.key_end.is_some() {
        keys.delete(id).map_err(ModelServerError::KeyStore)?;
    }
    change(|servers| {
        servers.retain(|server| server.id != id);
        Ok(())
    })
}

/// The key of a server for a launch, `None` for one that needs none.
pub fn key_of(keys: &dyn SecretStore, server: &ModelServer) -> Result<Option<String>> {
    if server.key_end.is_none() {
        return Ok(None);
    }
    match keys.get(&server.id).map_err(ModelServerError::KeyStore)? {
        Some(key) => Ok(Some(key)),
        None => Err(ModelServerError::KeyStore(
            "The saved API key is no longer in this computer's credential store. Enter it again."
                .into(),
        )),
    }
}

/// Why work can't start on the server now, or `None` when it can. A server
/// that is stopped is told here, before a tool starts and fails in its own
/// words. One that is slow or gives no clear answer is left to the tool,
/// and so is another company, whose service is not the person's to start.
pub(crate) fn not_answering(server: &ModelServer, key: Option<&str>) -> Option<String> {
    if server.company.is_some() {
        return None;
    }
    let address = EndpointAddress::parse(&server.address).ok()?;
    let ModelServer { name, .. } = server;
    match listed_models(&address, key) {
        Ok(models) => {
            let mut now = server.clone();
            now.models = models;
            now.not_ready().map(|reason| reason.to_string())
        }
        Err(EndpointProblem::Unreachable) => Some(format!(
            "The local model {name} does not answer. Start its server, then start this work again."
        )),
        Err(problem @ (EndpointProblem::KeyNeeded | EndpointProblem::KeyRefused)) => Some(format!(
            "{problem} Change the key of the local model {name} in gwt's settings."
        )),
        Err(_) => None,
    }
}

fn place_of(server: &ModelServer) -> Result<Place<'_>> {
    match (&server.company, server.other_company()) {
        (None, _) => Ok(Place::Address(&server.address)),
        (_, Some(company)) => Ok(Place::Company(company)),
        (Some(_), None) => Err(ModelServerError::Unsupported),
    }
}

fn given(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}

/// The last four characters, or none of a key so short that they would give
/// much of it away.
fn end_of(key: &str) -> String {
    let length = key.chars().count();
    if length < 12 {
        return String::new();
    }
    key.chars().skip(length - 4).collect()
}

fn take(server: &mut ModelServer, look: Look) {
    server.models = look.models;
    server.formats = look.formats;
    server.billing = look.billing.or(server.billing);
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    servers: Vec<ModelServer>,
}

pub(crate) fn path() -> PathBuf {
    gwt_core::paths::gwt_home().join("machine-state/model-servers.json")
}

fn load() -> io::Result<Saved> {
    let content = match fs::read_to_string(path()) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Saved::default()),
        Err(error) => return Err(error),
    };
    let saved: Saved = serde_json::from_str(&content)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if saved.schema_version > SCHEMA_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "local models were saved by a newer gwt",
        ));
    }
    Ok(saved)
}

fn one(id: &str) -> Result<ModelServer> {
    list()?
        .into_iter()
        .find(|server| server.id == id)
        .ok_or(ModelServerError::Unknown)
}

fn edit(id: &str, edit: impl FnOnce(&mut ModelServer)) -> Result<ModelServer> {
    change(|servers| {
        let server = servers
            .iter_mut()
            .find(|server| server.id == id)
            .ok_or(ModelServerError::Unknown)?;
        edit(server);
        Ok(server.clone())
    })
}

/// Changes the saved servers under the cross-process lock.
fn change<T>(change: impl FnOnce(&mut Vec<ModelServer>) -> Result<T>) -> Result<T> {
    let path = path();
    let lock_path = path.with_extension("lock");
    gwt_config::home::assert_test_path(&path);
    fs::create_dir_all(path.parent().expect("machine state parent"))?;
    let _lock = gwt_core::operation_deadline::NamedFileLock::acquire(&lock_path, "local models")?;
    let mut saved = load()?;
    let before = saved.clone();
    let result = change(&mut saved.servers)?;
    if saved != before {
        saved.schema_version = SCHEMA_VERSION;
        let bytes = serde_json::to_vec_pretty(&saved).map_err(io::Error::other)?;
        crate::scheduler::durable_atomic_write(&path, &bytes)?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests;
