//! Execution environment screens (Issue #7741, SPEC #7007 items 77-82).
//!
//! The definitions are machine-wide; each project's priority list is saved
//! with that project's Issues settings. This module builds the view the
//! screens show and applies their requests.

use std::{
    collections::BTreeSet,
    io::Read,
    sync::{mpsc, Arc, Mutex, PoisonError},
};

use super::*;
use base64::Engine;
use gwt::account_homes;
use gwt::execution_environments::{self as environments, model_servers, Store};
use gwt::protocol::{
    AccountSignInView, ExecutionAccountView, ExecutionEnvironmentProjectView,
    ExecutionEnvironmentView, ExecutionEnvironmentsView, ModelServerAction, ModelServerLookView,
    ModelServerToolView, ModelServerView, OtherCompanyView, PmExecutionEnvironmentsView,
    PoolAccountDeletionImpact, PoolAccountDirection, PoolAccountProviderView,
    PoolAccountSessionView, PoolExecutionAccountView, ProjectAccountsView,
    ProjectExecutionEnvironmentView, ProjectExecutionEnvironmentsView, SecretInput,
};
use gwt::{ProjectEnvironmentChoice, ProjectExecutionEnvironment};
use gwt_agent::model_connection::OtherCompany;
use gwt_terminal::{pty::SpawnConfig, PtyHandle};

const POOL_PROVIDER_CHOICES: [&str; 5] = ["claude", "codex", "grok", "gh", "agy"];

/// How long a sign-in that a phone started waits for its person. The codes the
/// makers give out end by then too.
const PHONE_LOGIN_TIME: std::time::Duration = std::time::Duration::from_secs(15 * 60);
/// A phone shows the text of a sign-in instead of its terminal, so no address
/// in it may be broken in two.
const PHONE_LOGIN_COLS: u16 = 1000;
const MAX_SAID_BYTES: usize = 64 * 1024;

pub(crate) struct PoolAccountLoginTerminal {
    id: String,
    active: Option<ActivePoolAccountLogin>,
    page: Arc<Mutex<LoginPage>>,
}

/// The page that shows a sign-in. A person at a phone leaves it to sign in on
/// the maker's page, and comes back to a new one.
struct LoginPage {
    client_id: String,
    /// What the sign-in said so far, for the next page of a phone. It is never
    /// written anywhere.
    said: Option<Vec<u8>>,
}

impl PoolAccountLoginTerminal {
    fn new(id: String, client_id: &str, on_phone: bool) -> Self {
        Self {
            id,
            active: None,
            page: Arc::new(Mutex::new(LoginPage {
                client_id: client_id.to_owned(),
                said: on_phone.then(Vec::new),
            })),
        }
    }

    fn client_id(&self) -> String {
        login_page(&self.page).client_id.clone()
    }

    /// Go on in the page `client_id` of the same phone.
    fn show_in(&self, client_id: &str) -> Option<BackendEvent> {
        let mut page = login_page(&self.page);
        page.client_id = client_id.to_owned();
        let said = page.said.as_ref()?;
        Some(BackendEvent::PoolAccountLoginStarted {
            login_id: self.id.clone(),
            account_id: self.active.as_ref()?.account_id.clone(),
            said_base64: Some(base64::engine::general_purpose::STANDARD.encode(said)),
        })
    }
}

fn login_page(page: &Mutex<LoginPage>) -> std::sync::MutexGuard<'_, LoginPage> {
    page.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The pages of this computer that paired phones have open (mobile-remote-access
/// FR-073).
#[derive(Default)]
pub(crate) struct PhonePages {
    /// By the page's client, with the newest page of each phone.
    pages: HashMap<String, PhonePage>,
    /// The last sign-in of each phone that is over, and the account that was
    /// here already.
    over: HashMap<String, (String, Option<String>)>,
}

#[derive(Clone)]
pub(super) struct PhonePage {
    pub(super) device_id: String,
    /// What the phone is called in the list of phones.
    pub(super) name: String,
}

impl PhonePages {
    pub(super) fn asked(&mut self, client_id: &str, page: PhonePage) {
        self.pages
            .retain(|_, other| other.device_id != page.device_id);
        self.pages.insert(client_id.to_owned(), page);
    }

    /// Whose sign-in it is that `client_id` asks about: that page's own, or its
    /// phone's.
    fn login_of(&self, client_id: &str) -> String {
        match self.pages.get(client_id) {
            Some(page) => format!("phone:{}", page.device_id),
            None => client_id.to_owned(),
        }
    }

    fn name_of(&self, client_id: &str) -> Option<String> {
        self.pages.get(client_id).map(|page| page.name.clone())
    }
}

struct ActivePoolAccountLogin {
    account_id: String,
    pty: Arc<PtyHandle>,
    input: mpsc::SyncSender<SecretInput>,
}

fn tool_name(tool: &str) -> String {
    gwt_agent::resolve_agent_id(tool).map_or_else(
        || tool.to_string(),
        |agent| agent.display_name().to_string(),
    )
}

fn service_name(tool: &str) -> String {
    environments::service_name(tool).map_or_else(|| tool_name(tool), str::to_string)
}

/// The tools a person can meet on these screens that gwt's hooks do not reach.
fn tools_without_hooks(store: &Store) -> Vec<String> {
    let tools: std::collections::BTreeSet<&str> = POOL_PROVIDER_CHOICES
        .into_iter()
        .chain(store.environments.iter().map(|item| item.via_tool.as_str()))
        .collect();
    tools
        .into_iter()
        .filter(|tool| {
            gwt_agent::resolve_agent_id(tool).is_none_or(|agent| {
                agent.retired_notice().is_none() && !gwt::managed_assets::has_managed_hooks(&agent)
            })
        })
        .map(str::to_owned)
        .collect()
}

fn project_root(context: Option<&ProjectContext>) -> Option<String> {
    context.map(|context| context.project_root.display().to_string())
}

/// One project gwt knows on this machine and its Issues settings.
pub(crate) struct KnownProject {
    pub(crate) root: PathBuf,
    pub(crate) title: String,
    /// What the project is called in a page's address.
    pub(crate) key: String,
    pub(crate) prefs: gwt::SchedulerPrefs,
}

/// Build the view from the definitions, the projects that use them, and the
/// tools installed on this machine. `current` is the project whose settings
/// are open, if any.
pub(crate) fn execution_environments_view(
    store: &Store,
    projects: &[KnownProject],
    current: Option<&Path>,
    installed: &dyn Fn(&str) -> bool,
    tool_settings: &dyn Fn(&str) -> environments::ToolSettings,
    signed_in: &dyn Fn(&environments::Account) -> Option<bool>,
) -> ExecutionEnvironmentsView {
    let lists: Vec<_> = projects
        .iter()
        .map(|project| (project, environments::project_list(store, &project.prefs)))
        .collect();
    let environments = store
        .environments
        .iter()
        .filter(|environment| !environments::is_retired(&environment.via_tool))
        .map(|environment| {
            let read_only = store.runtime_edit_refusal(&environment.id);
            ExecutionEnvironmentView {
                id: environment.id.clone(),
                name: environment.name.clone(),
                kind: store.kind(environment),
                account_id: environment.account_id.clone(),
                account_name: store
                    .account(&environment.account_id)
                    .map_or_else(String::new, |account| account.name.clone()),
                via_tool: environment.via_tool.clone(),
                via_tool_name: tool_name(&environment.via_tool),
                runtime: environment.runtime.clone(),
                tool_installed: installed(&environment.via_tool),
                delete_blocked_reason: store
                    .delete_refusal(&environment.id)
                    .map(|refusal| refusal.0),
                tool_settings: read_only
                    .is_some()
                    .then(|| tool_settings(&environment.via_tool)),
                runtime_read_only_reason: read_only.map(|refusal| refusal.0),
                settings_problem: None,
                projects: lists
                    .iter()
                    .filter_map(|(project, (_, list))| {
                        let position = list
                            .iter()
                            .position(|entry| entry.environment_id == environment.id)?;
                        Some(ExecutionEnvironmentProjectView {
                            project_root: project.root.display().to_string(),
                            title: project.title.clone(),
                            priority: position + 1,
                        })
                    })
                    .collect(),
                delete_impact: None,
            }
        })
        .collect();
    let project = lists
        .iter()
        .find(|(project, _)| Some(project.root.as_path()) == current)
        .map(
            |(project, (saved, list))| ProjectExecutionEnvironmentsView {
                project_root: project.root.display().to_string(),
                saved: *saved,
                same: project.prefs.uses_same_accounts(),
                accounts: store.accounts_of_project(&project.prefs),
                takes_later: project.prefs.environments_known.is_none(),
                runs_on: project.prefs.where_tasks_run(store, list),
                entries: list
                    .iter()
                    .filter(|entry| !environments::is_retired(&entry.tool))
                    .map(|entry| ProjectExecutionEnvironmentView {
                        environment_id: entry.environment_id.clone(),
                        tool: entry.tool.clone(),
                        tool_name: tool_name(&entry.tool),
                        name: store
                            .environment(&entry.environment_id)
                            .map(|environment| environment.name.clone()),
                        docker_service: entry.docker_service.clone(),
                        docker_lifecycle_intent: entry.docker_lifecycle_intent,
                    })
                    .collect(),
                docker_services: Vec::new(),
            },
        );
    let mut shown = std::collections::BTreeSet::new();
    let (pm_saved, pm_list) = store.pm_list();
    let pm = PmExecutionEnvironmentsView {
        saved: pm_saved,
        entries: pm_list
            .into_iter()
            .filter(|environment| !environments::is_retired(&environment.via_tool))
            .map(|environment| ProjectExecutionEnvironmentView {
                environment_id: environment.id.clone(),
                tool: environment.via_tool.clone(),
                tool_name: tool_name(&environment.via_tool),
                name: Some(environment.name.clone()),
                docker_service: None,
                docker_lifecycle_intent: None,
            })
            .collect(),
    };
    let kept: Vec<_> = store.accounts_of_retired_tools().collect();
    let shown_account = |id: &String| !kept.contains(&id);
    ExecutionEnvironmentsView {
        account_order: environments::account_order(store)
            .into_iter()
            .filter(shown_account)
            .collect(),
        pm_tools: gwt::pm_registry::tools_of_project_managers(store),
        accounts_off: store
            .accounts_not_used()
            .into_iter()
            .filter(shown_account)
            .collect(),
        accounts_found_on_a_key: store
            .accounts_found_on_a_key()
            .into_iter()
            .filter(|(id, _)| shown_account(id))
            .collect(),
        accounts_only_new_work_takes: store
            .accounts_only_new_work_takes()
            .into_iter()
            .filter(shown_account)
            .collect(),
        accounts_found: store
            .accounts_found_outside()
            .into_iter()
            .filter(shown_account)
            .collect(),
        model_servers: Vec::new(),
        pm,
        agent_priorities: store.agent_priorities.clone(),
        windows_shell_supported: cfg!(windows),
        tools_without_hooks: tools_without_hooks(store),
        pool_providers: Vec::new(),
        other_companies: Vec::new(),
        active_sessions: Vec::new(),
        accounts: store
            .accounts
            .iter()
            .filter(|account| shown_account(&account.id))
            .map(|account| ExecutionAccountView {
                id: account.id.clone(),
                name: account.name.clone(),
                tool: account.tool.clone(),
                tool_name: tool_name(&account.tool),
                service_name: service_name(&account.tool),
                key_end: account.api_key_end.clone(),
                given_name: account.has_given_name().then(|| account.name.clone()),
                email: None,
                sign_in: match signed_in(account) {
                    Some(true) => AccountSignInView::SignedIn,
                    Some(false) => AccountSignInView::SignedOut,
                    None => AccountSignInView::Unknown,
                },
                sign_in_identity: None,
                sign_in_blocked_reason: None,
                delete_blocked_reason: None,
                delete_impact: None,
                added_on_phone: account.added_on_phone.clone(),
            })
            .collect(),
        environments,
        project,
        // An open project is known by its worktree, and by the folder around it
        // in the list of recent ones.
        project_accounts: projects
            .iter()
            .filter(|project| shown.insert(project.key.as_str()))
            .map(|project| ProjectAccountsView {
                project_key: project.key.clone(),
                title: project.title.clone(),
                same: project.prefs.uses_same_accounts(),
                accounts: store.accounts_of_project(&project.prefs),
                takes_later: project.prefs.environments_known.is_none(),
                sign_ins_only: !project.prefs.takes_later_environments(),
            })
            .collect(),
    }
}

fn model_server_tools(
    tools: &[&str],
    installed: &dyn Fn(&str) -> bool,
) -> Vec<ModelServerToolView> {
    tools
        .iter()
        .map(|tool| ModelServerToolView {
            tool: (*tool).to_owned(),
            name: tool_name(tool),
            installed: installed(tool),
        })
        .collect()
}

fn other_company_view(company: OtherCompany, installed: &dyn Fn(&str) -> bool) -> OtherCompanyView {
    OtherCompanyView {
        id: company.id().to_owned(),
        name: company.name().to_owned(),
        product: company.product().to_owned(),
        tools: model_server_tools(&model_servers::tools_of(company), installed),
        refusal: environments::api_key_accounts::store_refusal(),
    }
}

/// Where the person's request points. Only the ids gwt sent are companies.
fn place<'a>(
    address: &'a str,
    company: Option<&str>,
) -> Result<model_servers::Place<'a>, model_servers::ModelServerError> {
    match company {
        None => Ok(model_servers::Place::Address(address)),
        Some(id) => OtherCompany::from_id(id)
            .map(model_servers::Place::Company)
            .ok_or(model_servers::ModelServerError::Unsupported),
    }
}

fn model_server_view(
    server: model_servers::ModelServer,
    installed: &dyn Fn(&str) -> bool,
) -> ModelServerView {
    ModelServerView {
        tools: model_server_tools(&server.tools(), installed),
        not_ready: server.not_ready().map(|reason| reason.to_string()),
        company: server
            .other_company()
            .map(|company| other_company_view(company, installed)),
        given_name: server.has_given_name().then(|| server.name.clone()),
        starts_with: server.models_by_itself(),
        id: server.id,
        name: server.name,
        address: server.address,
        key_end: server.key_end,
        model: server.model,
        models: server.models,
        added_on_phone: server.added_on_phone,
    }
}

/// Everything but a look, which changes nothing and has an answer of its own.
fn change_model_server(
    keys: &dyn gwt::github_apps::keys::SecretStore,
    action: ModelServerAction,
    phone: Option<&str>,
) -> Result<(), model_servers::ModelServerError> {
    use ModelServerAction as Action;
    match action {
        Action::Look { .. } => Ok(()),
        Action::Add {
            address,
            company,
            name,
            key,
            model,
        } => model_servers::add(
            keys,
            &model_servers::NewModelServer {
                place: place(&address, company.as_deref())?,
                name: &name,
                key: key.as_ref().map(SecretInput::expose),
                model: model.as_deref(),
                phone,
            },
        )
        .map(|_| ()),
        Action::ChooseModel { id, model } => model_servers::choose_model(&id, &model).map(|_| ()),
        Action::Refresh { id } => model_servers::refresh(keys, &id).map(|_| ()),
        Action::SetKey { id, key } => {
            model_servers::set_key(keys, &id, key.as_ref().map(SecretInput::expose)).map(|_| ())
        }
        Action::Rename { id, name } => model_servers::rename(&id, &name).map(|_| ()),
        Action::Delete { id } => model_servers::delete(keys, &id),
    }
}

fn deletion_impact(
    store: &Store,
    sessions: &[PoolAccountSessionView],
    account_id: Option<&str>,
    deleted_environments: &[String],
) -> PoolAccountDeletionImpact {
    let sessions = sessions
        .iter()
        .filter(|session| account_id == Some(session.execution_account.account_id.as_str()))
        .map(|session| session.title.clone())
        .collect();
    let agents = store
        .agent_priorities
        .iter()
        .filter(|(_, priority)| {
            priority
                .environment_ids
                .iter()
                .any(|id| deleted_environments.contains(id))
        })
        .map(|(member_id, _)| member_id.clone())
        .collect();
    PoolAccountDeletionImpact {
        sessions,
        agents,
        unknown_sessions: Vec::new(),
    }
}

fn account_deletion_impact(
    store: &Store,
    sessions: &[PoolAccountSessionView],
    account_id: &str,
) -> (Vec<String>, PoolAccountDeletionImpact) {
    let removed = store.clone().delete_account(account_id);
    let impact = deletion_impact(store, sessions, Some(account_id), &removed);
    (removed, impact)
}

fn account_session_view(
    sessions_dir: &Path,
    active: ActiveAgentSession,
    project_root: Option<&Path>,
) -> Option<PoolAccountSessionView> {
    let session =
        gwt_agent::session_ledger::load_session_candidate(sessions_dir, &active.session_id)?;
    let is_pm = gwt::pm_registry::session_is_registered_pm(
        &gwt::pm_registry::pm_prefs_path_for_repo_path(
            project_root.unwrap_or_else(|| Path::new(&active.agent_project_root)),
        ),
        &session.id,
    );
    let account = session.execution_account?;
    Some(PoolAccountSessionView {
        id: active.window_id,
        title: account_session_title(
            &active.display_name,
            is_pm,
            session.linked_issue_number,
            project_root,
        ),
        is_pm,
        execution_account: PoolExecutionAccountView {
            account_id: account.account_id,
        },
        account_switches: session.account_switches,
        other_account_ids: Vec::new(),
        issue_number: session.linked_issue_number.filter(|_| !is_pm),
        project_key: None,
    })
}

/// Tells the sessions of one tool apart: "Project Manager · notes-app",
/// "Claude Code · #2 · notes-app".
fn account_session_title(
    tool: &str,
    is_pm: bool,
    issue: Option<u64>,
    project_root: Option<&Path>,
) -> String {
    let mut parts = vec![if is_pm { "Project Manager" } else { tool }.to_string()];
    parts.extend(issue.map(|number| format!("#{number}")));
    parts.extend(project_root.map(gwt::project_title_from_worktree));
    parts.join(" · ")
}

/// Issue #7652 (SPEC #7007 items 243 and 251): the execution environment a
/// manual launch with `tool` runs on, its place on the project's list, and
/// why each entry ahead of it is not the one used.
pub(crate) fn launch_wizard_environment_view(
    store: &Store,
    prefs: &gwt::SchedulerPrefs,
    tool: &str,
    installed: &dyn Fn(&str) -> bool,
) -> Option<gwt::LaunchWizardExecutionEnvironmentView> {
    let agent = gwt_agent::resolve_agent_id(tool)?;
    let (_, list) = environments::project_list(store, prefs);
    let position = list
        .iter()
        .position(|entry| gwt_agent::resolve_agent_id(&entry.tool).as_ref() == Some(&agent));
    let environment = match position {
        Some(index) => store.environment(&list[index].environment_id),
        None => store.environment_for_tool(tool),
    };
    if position.is_none() && environment.is_none() {
        return None;
    }
    let chosen = tool_name(tool);
    // A tool the project launches without a registered environment keeps its
    // place on the list under its own name.
    let entry_name = |entry: &ProjectExecutionEnvironment| {
        store
            .environment(&entry.environment_id)
            .map_or_else(|| tool_name(&entry.tool), |found| found.name.clone())
    };
    let skipped = list[..position.unwrap_or(0)]
        .iter()
        .enumerate()
        .map(|(index, entry)| gwt::LaunchWizardSkippedEnvironmentView {
            priority: index + 1,
            name: entry_name(entry),
            reason: if installed(&entry.tool) {
                format!("{chosen} was chosen for this launch.")
            } else {
                format!(
                    "{} is not installed on this computer.",
                    tool_name(&entry.tool)
                )
            },
        })
        .collect();
    Some(gwt::LaunchWizardExecutionEnvironmentView {
        name: environment.map_or_else(|| chosen.clone(), |found| found.name.clone()),
        via_tool_name: chosen,
        priority: position.map(|index| index + 1),
        list_len: list.len(),
        note: match position {
            Some(0) => "First on this project's list.".to_string(),
            Some(index) => format!(
                "Number {} of {} on this project's list.",
                index + 1,
                list.len()
            ),
            None => "Not on this project's list. It is used for this launch only.".to_string(),
        },
        skipped,
    })
}

/// What a project saves for the accounts chosen for it, or for the same ones
/// as this computer without a list (tools-and-accounts FR-031).
fn accounts_choice(
    store: &Store,
    before: Option<&BTreeSet<String>>,
    account_ids: Option<Vec<String>>,
) -> Result<ProjectEnvironmentChoice, String> {
    let Some(ids) = account_ids else {
        return Ok(ProjectEnvironmentChoice::of_accounts(None));
    };
    if ids.is_empty() {
        return Err("Keep at least one account for this project.".into());
    }
    let companies = environments::companies::keys();
    if (ids.iter()).any(|id| store.account(id).is_none() && !companies.contains(id)) {
        return Err("An account on the list no longer exists. Reload and try again.".into());
    }
    // What it chose of a tool gwt no longer works with stays, unseen.
    let kept = store
        .accounts_of_retired_tools()
        .filter(|id| before.is_some_and(|before| before.contains(*id)));
    Ok(ProjectEnvironmentChoice::of_accounts(Some(
        kept.cloned().chain(ids).collect(),
    )))
}

/// Save which accounts a project that is about to open uses, before anything
/// starts in it (runtime-environment-model FR-021).
pub(crate) fn save_opening_accounts(
    project_root: &Path,
    account_ids: Vec<String>,
) -> Result<(), String> {
    let store = environments::load().map_err(|error| error.to_string())?;
    let path = gwt::scheduler_prefs_path_for_repo_path(project_root);
    let before = gwt::load_scheduler_prefs(&path).map_err(|error| error.to_string())?;
    let before = before.environments_known.as_ref();
    let choice = accounts_choice(&store, before, Some(account_ids))?;
    gwt::mutate_scheduler_prefs(&path, |prefs| {
        prefs.environments_off = choice.off.clone();
        prefs.sign_ins_off = choice.sign_ins_off.clone();
        prefs.environments_known = choice.known.clone();
    })
    .map(|_| ())
    .map_err(|error| format!("Could not save which accounts the project uses: {error}"))
}

/// Whether a project already has a choice of its own, so opening it again
/// does not ask.
pub(crate) fn environments_chosen(prefs_path: &Path) -> bool {
    gwt::load_scheduler_prefs(prefs_path).is_ok_and(|prefs| {
        prefs.environments_off.is_some()
            || !prefs.execution_environments.is_empty()
            || !prefs.sign_ins_off.is_empty()
    })
}

/// `list` with the given Docker values of one entry replaced.
pub(crate) fn project_list_with_docker(
    mut list: Vec<ProjectExecutionEnvironment>,
    environment_id: &str,
    docker_service: Option<Option<String>>,
    docker_lifecycle_intent: Option<Option<gwt_agent::DockerLifecycleIntent>>,
) -> Result<Vec<ProjectExecutionEnvironment>, String> {
    let entry = list
        .iter_mut()
        .find(|entry| entry.environment_id == environment_id)
        .ok_or("This tool is no longer on the list. Reload and try again.")?;
    if let Some(service) = docker_service {
        entry.docker_service = service;
    }
    if let Some(lifecycle) = docker_lifecycle_intent {
        entry.docker_lifecycle_intent = lifecycle;
    }
    Ok(gwt::normalize_project_execution_environments(list))
}

/// Each project's list once `environment_ids` are deleted, for the projects
/// whose list has to change. A list that would become empty is left alone:
/// that project goes back to choosing from its launch candidates. A project
/// that uses this computer's environments has no list to change.
pub(crate) fn lists_without_environments(
    store: &Store,
    projects: &[KnownProject],
    environment_ids: &[String],
) -> Vec<(PathBuf, Vec<ProjectExecutionEnvironment>)> {
    projects
        .iter()
        .filter(|project| project.prefs.environments_off.is_none())
        .filter_map(|project| {
            let (_, list) = environments::project_list(store, &project.prefs);
            let kept: Vec<_> = list
                .iter()
                .filter(|entry| !environment_ids.contains(&entry.environment_id))
                .cloned()
                .collect();
            (kept.len() != list.len() && !kept.is_empty()).then(|| (project.root.clone(), kept))
        })
        .collect()
}

fn load_known_projects(roots: Vec<(PathBuf, String)>) -> Vec<KnownProject> {
    roots
        .into_iter()
        .filter_map(|(root, title)| {
            let path = gwt::scheduler_prefs_path_for_repo_path(&root);
            // <projects>/<key>/project-state/issue-monitor.json
            let key = path.ancestors().nth(2)?.file_name()?.to_str()?.to_owned();
            let prefs = gwt::load_scheduler_prefs(&path).ok()?;
            Some(KnownProject {
                root,
                title,
                key,
                prefs,
            })
        })
        .collect()
}

pub(super) fn installed_tools(cache: &LaunchWizardMemoryCache) -> Vec<String> {
    cache
        .agent_options()
        .into_iter()
        .filter(|option| option.available)
        .map(|option| option.id)
        .collect()
}

impl AppRuntime {
    /// Projects open in a tab, then recently opened ones.
    pub(super) fn known_projects(&self) -> Vec<KnownProject> {
        load_known_projects(self.known_project_roots())
    }

    /// The in-memory half of [`Self::known_projects`]: no disk access, so it
    /// is safe on the GUI event loop (Issue #7869 AC-1).
    fn known_project_roots(&self) -> Vec<(PathBuf, String)> {
        let mut seen = std::collections::BTreeSet::new();
        self.listed_tabs()
            .map(|tab| (tab.project_root.clone(), tab.title.clone()))
            .chain(
                self.recent_projects
                    .iter()
                    .filter(|project| !project.off_list)
                    .map(|project| (project.path.clone(), project.title.clone())),
            )
            .filter(|(root, _)| seen.insert(root.clone()))
            .collect()
    }

    pub(super) fn installed_tools(&self) -> Vec<String> {
        installed_tools(&self.launch_wizard_cache)
    }

    fn execution_environments_event(
        store: std::io::Result<Store>,
        projects: &[KnownProject],
        installed: &[String],
        project_root: Option<&Path>,
        active: Vec<(ActiveAgentSession, Option<PathBuf>)>,
        sessions_dir: &Path,
    ) -> BackendEvent {
        match store {
            Ok(store) => {
                let is_installed = |tool: &str| {
                    gwt_agent::resolve_agent_id(tool).is_some_and(|agent| {
                        installed
                            .iter()
                            .any(|id| gwt_agent::resolve_agent_id(id).as_ref() == Some(&agent))
                    })
                };
                let sign_ins: HashMap<_, _> = store
                    .accounts
                    .iter()
                    .map(|account| (account.id.as_str(), account_homes::pool_sign_in(account)))
                    .collect();
                let mut view = execution_environments_view(
                    &store,
                    projects,
                    project_root,
                    &is_installed,
                    &environments::tool_settings,
                    &|account| {
                        let signed_in = sign_ins[account.id.as_str()].is_some();
                        match gwt_agent::resolve_agent_id(&account.tool)? {
                            gwt_agent::AgentId::MuseCode => None,
                            _ => Some(signed_in),
                        }
                    },
                );
                view.model_servers = match model_servers::list() {
                    Ok(servers) => {
                        let off = servers.iter().filter(|key| key.waits_to_be_turned_on());
                        view.accounts_off.extend(off.map(|key| key.id.clone()));
                        servers
                            .into_iter()
                            .map(|server| model_server_view(server, &is_installed))
                            .collect()
                    }
                    Err(error) => {
                        tracing::warn!(%error, "the local models could not be read");
                        Vec::new()
                    }
                };
                for environment in &mut view.environments {
                    environment.settings_problem =
                        environments::tool_settings_problem(&environment.via_tool);
                }
                if let Some(project) = view.project.as_mut() {
                    project.docker_services =
                        super::wizard::project_docker_services(Path::new(&project.project_root));
                }
                let unknown_via_sessions = |ids: &[String]| {
                    let mut titles: Vec<_> = active
                        .iter()
                        .filter(|(session, _)| {
                            ids.iter().any(|id| {
                                store.environment(id).is_some_and(|env| {
                                    store.kind(env) == environments::EnvironmentKind::Via
                                        && env.via_tool == session.agent_id
                                })
                            })
                        })
                        .map(|(session, _)| session.display_name.clone())
                        .collect();
                    titles.sort();
                    titles
                };
                let mut sessions: Vec<_> = active
                    .iter()
                    .filter_map(|(active, root)| {
                        let visible =
                            project_root.is_none_or(|scope| root.as_deref() == Some(scope));
                        let mut row =
                            account_session_view(sessions_dir, active.clone(), root.as_deref())?;
                        let project = projects
                            .iter()
                            .find(|project| root.as_ref() == Some(&project.root));
                        row.project_key = project.map(|project| project.key.clone());
                        // What the project may use, in the order it is asked.
                        let of_project = root
                            .as_deref()
                            .and_then(|root| store.clone().for_project(root).ok());
                        let used = of_project.as_ref().unwrap_or(&store);
                        let waiting = used.accounts_that_wait_for_a_yes();
                        row.other_account_ids = used.accounts_to_go_on_with(
                            &row.execution_account.account_id,
                            |account| {
                                !waiting.contains(&account.id)
                                    && sign_ins
                                        .get(account.id.as_str())
                                        .is_some_and(Option::is_some)
                            },
                        );
                        Some((visible, row))
                    })
                    .collect();
                sessions.sort_by(|(_, a), (_, b)| a.title.cmp(&b.title).then(a.id.cmp(&b.id)));
                let all_sessions: Vec<_> = sessions.iter().map(|(_, row)| row.clone()).collect();
                view.active_sessions = sessions
                    .into_iter()
                    .filter_map(|(visible, row)| visible.then_some(row))
                    .collect();
                view.other_companies = OtherCompany::ALL
                    .into_iter()
                    .map(|company| other_company_view(company, &is_installed))
                    .collect();
                view.pool_providers = POOL_PROVIDER_CHOICES
                    .iter()
                    .map(|&tool| PoolAccountProviderView {
                        tool: tool.to_owned(),
                        tool_name: tool_name(tool),
                        service_name: service_name(tool),
                        api_key: gwt::setup_checks::ApiKeyWay::of(tool),
                        one_account_here: is_installed(tool)
                            && store.only_account_refusal(tool).is_some(),
                        blocked_reason: Store::pool_add_refusal(tool)
                            .map(|reason| reason.0)
                            .or_else(|| {
                                (!is_installed(tool))
                                    .then(|| "This tool is not installed. Install it first.".into())
                            })
                            .or_else(|| store.only_account_refusal(tool).map(|reason| reason.0)),
                    })
                    .collect();
                let names = gwt::agent_registry::SessionMemberSnapshot::load()
                    .map(|snapshot| {
                        snapshot
                            .registered_members()
                            .into_iter()
                            .collect::<HashMap<_, _>>()
                    })
                    .unwrap_or_default();
                for row in &mut view.accounts {
                    let Some(account) = store.account(&row.id) else {
                        continue;
                    };
                    row.sign_in_identity = sign_ins[account.id.as_str()]
                        .as_ref()
                        .and_then(|state| state.identity.clone())
                        .or_else(|| account.sign_in_identity.clone());
                    row.email = account_homes::account_email(
                        &account.tool,
                        account.credential_home.as_deref().map(Path::new),
                    )
                    .filter(|_| !account.uses_api_key());
                    row.sign_in_blocked_reason =
                        account_homes::pool_login_refusal(account).map(str::to_owned);
                    row.delete_blocked_reason = store
                        .pool_delete_refusal(&account.id)
                        .map(|reason| reason.0);
                    if row.delete_blocked_reason.is_none() {
                        let (removed, mut impact) =
                            account_deletion_impact(&store, &all_sessions, &account.id);
                        impact.unknown_sessions = unknown_via_sessions(&removed);
                        name_affected_agents(&mut impact, &names);
                        row.delete_impact = Some(impact);
                    }
                }
                for row in &mut view.environments {
                    if row.delete_blocked_reason.is_none() {
                        let mut impact = deletion_impact(
                            &store,
                            &all_sessions,
                            None,
                            std::slice::from_ref(&row.id),
                        );
                        impact.unknown_sessions =
                            unknown_via_sessions(std::slice::from_ref(&row.id));
                        name_affected_agents(&mut impact, &names);
                        row.delete_impact = Some(impact);
                    }
                }
                BackendEvent::ExecutionEnvironments {
                    view: Box::new(view),
                }
            }
            Err(error) => BackendEvent::ExecutionEnvironmentError {
                message: format!("Could not read the tools and accounts: {error}"),
                project_root: project_root.map(|path| path.display().to_string()),
            },
        }
    }

    fn refresh_execution_environments(
        &self,
        client_id: &str,
        context: Option<&ProjectContext>,
    ) -> Vec<OutboundEvent> {
        // Issue #7869 AC-2: a plain refresh resent while this client's read
        // runs joins it. A refresh after a mutation always runs its own step.
        let root = context.map(|context| context.project_root.to_string_lossy().into_owned());
        let key = format!(
            "execution-environments\0{client_id}\0{}",
            root.unwrap_or_default()
        );
        self.spawn_execution_environments_refresh(client_id, context, || Ok(()), Some(key))
    }

    /// Ask a server or a company what it offers, for the form that adds it.
    fn look_at_model_server(
        &self,
        client_id: &str,
        address: String,
        company: Option<String>,
        key: Option<SecretInput>,
    ) -> Vec<OutboundEvent> {
        let agent_cache = self.launch_wizard_cache.clone();
        let proxy = self.proxy.clone();
        let (reply_to, asked) = (client_id.to_owned(), (address.clone(), company.clone()));
        match self.blocking_tasks.try_spawn_reading(move || {
            let look = place(&address, company.as_deref()).and_then(|place| {
                model_servers::look(place, key.as_ref().map(SecretInput::expose))
            });
            let installed = installed_tools(&agent_cache);
            let is_installed = |tool: &str| {
                installed
                    .iter()
                    .any(|id| gwt_agent::resolve_agent_id(id) == gwt_agent::resolve_agent_id(tool))
            };
            let (look, error) = match look {
                Ok(look) => (
                    Some(ModelServerLookView {
                        tools: model_server_tools(
                            &(company.as_deref().and_then(OtherCompany::from_id)).map_or_else(
                                || model_servers::tools_for(&look.formats),
                                model_servers::tools_of,
                            ),
                            &is_installed,
                        ),
                        starts_with: match (&company, &look.models) {
                            (Some(_), Some(models)) => {
                                environments::companies::models_by_itself(models.iter())
                            }
                            _ => Vec::new(),
                        },
                        models: look.models,
                        sends_in_clear: model_servers::sends_in_clear(&address),
                    }),
                    None,
                ),
                Err(error) => (None, Some(error.to_string())),
            };
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                reply_to,
                BackendEvent::ModelServerLook {
                    address,
                    company,
                    look,
                    error,
                },
            )]));
        }) {
            Ok(_) => Vec::new(),
            Err(error) => vec![OutboundEvent::reply(
                client_id,
                BackendEvent::ModelServerLook {
                    address: asked.0,
                    company: asked.1,
                    look: None,
                    error: Some(error.to_string()),
                },
            )],
        }
    }

    fn refresh_execution_environments_after(
        &self,
        client_id: &str,
        context: Option<&ProjectContext>,
        before_refresh: impl FnOnce() -> std::io::Result<()> + Send + 'static,
    ) -> Vec<OutboundEvent> {
        self.spawn_execution_environments_refresh(client_id, context, before_refresh, None)
    }

    fn spawn_execution_environments_refresh(
        &self,
        client_id: &str,
        context: Option<&ProjectContext>,
        before_refresh: impl FnOnce() -> std::io::Result<()> + Send + 'static,
        coalesce_key: Option<String>,
    ) -> Vec<OutboundEvent> {
        // Issue #7869 AC-1: project prefs reads and agent detection can wait
        // on other processes, so only in-memory state is captured here.
        let roots = self.known_project_roots();
        let agent_cache = self.launch_wizard_cache.clone();
        let root = context.map(|context| context.project_root.clone());
        let active: Vec<_> = self
            .active_agent_sessions
            .values()
            .map(|active| {
                (
                    active.clone(),
                    self.tab(&active.tab_id).map(|tab| tab.project_root.clone()),
                )
            })
            .collect();
        let sessions_dir = self.sessions_dir.clone();
        let proxy = self.proxy.clone();
        let reply_to = client_id.to_owned();
        let reads = self.coalesced_reads.clone();
        if let Some(key) = &coalesce_key {
            if !reads.begin(key) {
                return Vec::new();
            }
        }
        let worker_key = coalesce_key.clone();
        let worker_reads = reads.clone();
        match self.blocking_tasks.try_spawn(move || {
            let prepared = before_refresh();
            let read = || {
                let event = match &prepared {
                    Ok(()) => Self::execution_environments_event(
                        environments::adopt_signed_in_accounts(),
                        &load_known_projects(roots.clone()),
                        &installed_tools(&agent_cache),
                        root.as_deref(),
                        active.clone(),
                        &sessions_dir,
                    ),
                    Err(error) => BackendEvent::ExecutionEnvironmentError {
                        message: error.to_string(),
                        project_root: root.as_ref().map(|path| path.display().to_string()),
                    },
                };
                proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                    reply_to.clone(),
                    event,
                )]));
            };
            match &worker_key {
                Some(key) => worker_reads.run(key, read),
                None => read(),
            }
        }) {
            Ok(_) => Vec::new(),
            Err(error) => {
                if let Some(key) = &coalesce_key {
                    reads.abandon(key);
                }
                Self::execution_environment_error(client_id, context, error.to_string())
            }
        }
    }

    fn execution_environment_error(
        client_id: &str,
        context: Option<&ProjectContext>,
        message: String,
    ) -> Vec<OutboundEvent> {
        vec![OutboundEvent::reply(
            client_id,
            BackendEvent::ExecutionEnvironmentError {
                message,
                project_root: project_root(context),
            },
        )]
    }

    /// Save one project's list through the daemon that owns its settings,
    /// or directly when no daemon is running for it.
    fn save_project_execution_environments(
        &self,
        project_root: &Path,
        list: Vec<ProjectExecutionEnvironment>,
    ) -> Result<(), String> {
        self.save_project_environment_control(
            project_root,
            serde_json::json!({ "execution_environments": list }),
            |monitor| {
                monitor.set_execution_environments(list);
            },
        )
    }

    fn save_project_environment_control(
        &self,
        project_root: &Path,
        control: serde_json::Value,
        local: impl FnOnce(&mut gwt::SchedulerState),
    ) -> Result<(), String> {
        match self.publish_scheduler_control(project_root, control) {
            Ok(()) => Ok(()),
            Err(error) if error.allows_local_fallback() => self
                .commit_local_scheduler_control_for_project(project_root, local)
                .map(|_| ())
                .map_err(|error| error.to_string()),
            Err(error) => Err(error.to_string()),
        }
    }

    /// Save which accounts the project uses. What is running goes on.
    fn set_project_accounts(
        &self,
        project_root: &Path,
        account_ids: Option<Vec<String>>,
    ) -> Result<(), String> {
        let store = environments::load().map_err(|error| error.to_string())?;
        let path = gwt::scheduler_prefs_path_for_repo_path(project_root);
        let before = gwt::load_scheduler_prefs(&path).map_err(|error| error.to_string())?;
        let before = before.environments_known.as_ref();
        self.save_project_environment_choice(
            project_root,
            accounts_choice(&store, before, account_ids)?,
        )
    }

    fn save_project_environment_choice(
        &self,
        project_root: &Path,
        choice: ProjectEnvironmentChoice,
    ) -> Result<(), String> {
        self.save_project_environment_control(
            project_root,
            serde_json::json!({ "environment_choice": choice }),
            |monitor| monitor.set_environment_choice(choice),
        )
    }

    pub(super) fn execution_environment_events(
        &mut self,
        client_id: &str,
        context: Option<&ProjectContext>,
        event: FrontendEvent,
    ) -> Vec<OutboundEvent> {
        if matches!(
            event,
            FrontendEvent::AddPoolAccount { .. } | FrontendEvent::SignInPoolAccount { .. }
        ) && self
            .pool_account_logins
            .contains_key(&self.phone_pages.login_of(client_id))
        {
            return Self::execution_environment_error(
                client_id,
                context,
                "Close the current sign-in terminal first.".into(),
            );
        }
        let phone = self.phone_pages.name_of(client_id);
        let outcome: Result<(), String> = match event {
            FrontendEvent::GetExecutionEnvironments => {
                let mut events = self.go_on_with_phone_login(client_id);
                events.extend(self.refresh_execution_environments(client_id, context));
                return events;
            }
            FrontendEvent::AddPoolAccount { tool } => {
                return self.prepare_pool_account_login(client_id, context, move || {
                    environments::enroll_pool_account(&tool)
                        .and_then(|account| match &phone {
                            Some(phone) => environments::note_phone(&account.id, phone),
                            None => Ok(account),
                        })
                        .map_err(|error| error.to_string())
                });
            }
            FrontendEvent::SignInPoolAccount { account_id } => {
                return self.prepare_pool_account_login(client_id, context, move || {
                    environments::account_to_sign_in(&account_id)
                });
            }
            FrontendEvent::SaveCopilotAccount {
                account_id,
                login,
                token,
            } => {
                return self.refresh_execution_environments_after(client_id, context, move || {
                    environments::save_copilot_account(
                        account_id.as_deref(),
                        &login,
                        token.expose(),
                    )
                    .map(|added| {
                        if let Some((id, phone)) = added.zip(phone) {
                            note_phone(&id, &phone);
                        }
                    })
                });
            }
            FrontendEvent::ModelServer {
                action:
                    ModelServerAction::Look {
                        address,
                        company,
                        key,
                    },
            } => return self.look_at_model_server(client_id, address, company, key),
            FrontendEvent::ModelServer { action } => {
                return self.refresh_execution_environments_after(client_id, context, move || {
                    change_model_server(
                        &gwt::github_apps::keys::OsSecretStore::MODEL_KEYS,
                        action,
                        phone.as_deref(),
                    )
                    .map_err(std::io::Error::other)
                });
            }
            FrontendEvent::SaveApiKeyAccount { tool, key } => {
                return self.refresh_execution_environments_after(client_id, context, move || {
                    environments::api_key_accounts::add(
                        &gwt::github_apps::keys::OsSecretStore::MODEL_KEYS,
                        &tool,
                        key.expose(),
                    )
                    .map(|added| {
                        if let Some(phone) = phone {
                            note_phone(&added.id, &phone);
                        }
                    })
                });
            }
            FrontendEvent::PoolAccountLoginInput { login_id, data } => {
                if phone.is_some() && data.expose().is_empty() {
                    return self.is_phone_login_there(client_id, login_id);
                }
                if let Some(login) = self
                    .pool_account_logins
                    .get(&self.phone_pages.login_of(client_id))
                    .filter(|login| login.id == login_id)
                    .and_then(|login| login.active.as_ref())
                {
                    if login.input.try_send(data).is_err() {
                        return Self::execution_environment_error(
                            client_id,
                            context,
                            "The sign-in terminal is busy or closed.".into(),
                        );
                    }
                }
                return Vec::new();
            }
            FrontendEvent::ClosePoolAccountLogin { login_id } => {
                let owner = self.phone_pages.login_of(client_id);
                if self
                    .pool_account_logins
                    .get(&owner)
                    .is_some_and(|login| login.id == login_id)
                {
                    self.close_pool_account_login(&owner);
                }
                return Vec::new();
            }
            FrontendEvent::ResumeNextPoolAccount { id, account_id } => {
                let mut events = self.resume_with_next_account_events(&id, account_id);
                events.extend(self.refresh_execution_environments(client_id, context));
                return events;
            }
            FrontendEvent::MovePoolAccount {
                account_id,
                direction,
            } => {
                return self.refresh_execution_environments_after(client_id, context, move || {
                    environments::mutate(|store| {
                        Ok(store.move_pool_account(
                            &account_id,
                            direction == PoolAccountDirection::Up,
                        )?)
                    })
                    .map(|_| ())
                });
            }
            FrontendEvent::UsePoolAccount { account_id } => {
                return self.refresh_execution_environments_after(client_id, context, move || {
                    environments::mutate(|store| Ok(store.use_pool_account(&account_id)?))
                        .map(|_| ())
                });
            }
            FrontendEvent::SetAccountOrder { account_ids } => {
                return self.refresh_execution_environments_after(client_id, context, move || {
                    environments::set_account_order(&account_ids)
                });
            }
            FrontendEvent::SetAccountUsed { account_id, on } => {
                return self.refresh_execution_environments_after(client_id, context, move || {
                    environments::set_account_used(&account_id, on)
                });
            }
            FrontendEvent::RenamePoolAccount { account_id, name } => {
                environments::mutate(|store| Ok(store.rename_account(&account_id, &name)?))
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            }
            FrontendEvent::DeletePoolAccount { account_id } => {
                return match self.delete_pool_account(&account_id) {
                    Ok(()) => {
                        self.schedule_sign_in_removal();
                        let mut events = self.resume_after_account_deletion(&account_id);
                        events.extend(self.refresh_execution_environments(client_id, context));
                        events
                    }
                    Err(message) => Self::execution_environment_error(client_id, context, message),
                };
            }
            FrontendEvent::AddExecutionEnvironment {
                account_id,
                via_tool,
                name,
            } => environments::mutate(|store| {
                if let Some(notice) =
                    gwt_agent::resolve_agent_id(&via_tool).and_then(|tool| tool.retired_notice())
                {
                    return Err(std::io::Error::other(notice));
                }
                if let Some(refusal) = store
                    .account(&account_id)
                    .and_then(|account| environments::plan_refusal(&account.tool, &via_tool))
                {
                    return Err(refusal.into());
                }
                store.register_via(&account_id, &via_tool, name.as_deref())?;
                Ok(())
            })
            .map(|_| ())
            .map_err(|error| error.to_string()),
            FrontendEvent::UpdateExecutionEnvironment {
                environment_id,
                name,
                runtime,
            } => environments::mutate(|store| {
                store.update_environment(&environment_id, name.as_deref(), runtime)?;
                Ok(())
            })
            .map(|_| ())
            .map_err(|error| error.to_string()),
            FrontendEvent::DeleteExecutionEnvironment { environment_id } => {
                self.delete_execution_environment(&environment_id)
            }
            FrontendEvent::SetProjectAccounts { account_ids } => match context {
                Some(context) => self.set_project_accounts(&context.project_root, account_ids),
                None => Err("Open a project to choose its accounts.".into()),
            },
            FrontendEvent::SetProjectRunsOn { target } => match context {
                Some(context) => self.save_project_environment_control(
                    &context.project_root,
                    serde_json::json!({ "runs_on": target }),
                    |monitor| monitor.set_runs_on(target),
                ),
                None => Err("Open a project to choose where its tasks run.".into()),
            },
            FrontendEvent::SetProjectEnvironmentDocker {
                environment_id,
                docker_service,
                docker_lifecycle_intent,
            } => match context {
                Some(context) => self.change_project_execution_environments(
                    &context.project_root,
                    |_, current| {
                        project_list_with_docker(
                            current,
                            &environment_id,
                            docker_service,
                            docker_lifecycle_intent,
                        )
                    },
                ),
                None => Err("Open a project to change its tools and accounts.".into()),
            },
            FrontendEvent::SetPmExecutionEnvironments { environment_ids } => {
                environments::mutate(|store| Ok(store.set_pm_list(&environment_ids)?))
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            }
            FrontendEvent::SetAgentExecutionEnvironments {
                member_id,
                environment_ids,
                downgrade_environment_ids,
            } => self.set_agent_execution_environments(
                &member_id,
                &environment_ids,
                &downgrade_environment_ids,
            ),
            _ => return Vec::new(),
        };
        match outcome {
            Ok(()) => self.refresh_execution_environments(client_id, context),
            Err(message) => Self::execution_environment_error(client_id, context, message),
        }
    }

    fn prepare_pool_account_login(
        &mut self,
        client_id: &str,
        context: Option<&ProjectContext>,
        prepare: impl FnOnce() -> Result<environments::Account, String> + Send + 'static,
    ) -> Vec<OutboundEvent> {
        let login_id = uuid::Uuid::new_v4().to_string();
        let on_phone = self.phone_pages.pages.contains_key(client_id);
        let pending = PoolAccountLoginTerminal::new(login_id.clone(), client_id, on_phone);
        let owner = self.phone_pages.login_of(client_id);
        let of = owner.clone();
        let project_root = context.map(|context| context.project_root.clone());
        let proxy = self.proxy.clone();
        match self.blocking_tasks.try_spawn(move || {
            proxy.send(UserEvent::PoolAccountLoginPrepared {
                client_id: of,
                login_id,
                project_root,
                result: prepare(),
            });
        }) {
            Ok(_) => {
                self.pool_account_logins.insert(owner, pending);
                Vec::new()
            }
            Err(error) => Self::execution_environment_error(client_id, context, error.to_string()),
        }
    }

    /// `owner` is whose sign-in it is: see [`PhonePages::login_of`].
    pub(crate) fn pool_account_login_prepared(
        &mut self,
        owner: String,
        login_id: String,
        root: Option<PathBuf>,
        result: Result<environments::Account, String>,
    ) -> Vec<OutboundEvent> {
        let Some(client_id) = self
            .pool_account_logins
            .get(&owner)
            .filter(|login| login.id == login_id)
            .map(PoolAccountLoginTerminal::client_id)
        else {
            return Vec::new();
        };
        let outcome =
            result.and_then(|account| self.start_pool_account_login(&owner, &login_id, &account));
        let context = root.as_ref().and_then(|root| {
            self.project_contexts()
                .into_iter()
                .find(|context| context.project_root == *root)
        });
        match outcome {
            Ok(event) => {
                let mut events = vec![OutboundEvent::reply(&client_id, event)];
                events.extend(self.refresh_execution_environments(&client_id, context.as_ref()));
                events
            }
            Err(message) => {
                self.close_pool_account_login(&owner);
                Self::execution_environment_error(&client_id, context.as_ref(), message)
            }
        }
    }

    /// Bring the open sign-in of a phone to the page it has now.
    fn go_on_with_phone_login(&self, client_id: &str) -> Vec<OutboundEvent> {
        self.pool_account_logins
            .get(&self.phone_pages.login_of(client_id))
            .and_then(|login| login.show_in(client_id))
            .map(|event| OutboundEvent::reply(client_id, event))
            .into_iter()
            .collect()
    }

    fn is_phone_login_there(&self, client_id: &str, login_id: String) -> Vec<OutboundEvent> {
        let owner = self.phone_pages.login_of(client_id);
        let login = self.pool_account_logins.get(&owner);
        if login.is_some_and(|login| login.id == login_id) {
            return self.go_on_with_phone_login(client_id);
        }
        let over = self.phone_pages.over.get(&owner);
        let already_added = over
            .filter(|(id, _)| *id == login_id)
            .and_then(|(_, already)| already.clone());
        vec![OutboundEvent::reply(
            client_id,
            BackendEvent::PoolAccountLoginFinished {
                login_id,
                already_added,
            },
        )]
    }

    fn start_pool_account_login(
        &mut self,
        owner: &str,
        id: &str,
        account: &environments::Account,
    ) -> Result<BackendEvent, String> {
        if environments::load()
            .map_err(|error| error.to_string())?
            .account(&account.id)
            != Some(account)
        {
            return Err("This account changed. Reload and try again.".into());
        }
        let on_phone = self
            .pool_account_logins
            .get(owner)
            .is_some_and(|login| login_page(&login.page).said.is_some());
        let command = match on_phone {
            true => account_homes::phone_login_command(account),
            false => account_homes::login_command(account),
        }
        .map_err(|error| error.to_string())?;
        let started = self.open_login_terminal(owner, id, &account.id, command)?;
        if on_phone {
            self.end_phone_login_in_time(owner);
        }
        Ok(started)
    }

    /// Run a sign-in command in a terminal of `owner`. It belongs to that
    /// client or phone alone and leaves no transcript.
    fn open_login_terminal(
        &mut self,
        owner: &str,
        id: &str,
        account_id: &str,
        command: account_homes::AccountLogin,
    ) -> Result<BackendEvent, String> {
        if self
            .pool_account_logins
            .values()
            .filter_map(|login| login.active.as_ref())
            .any(|login| login.account_id == account_id)
        {
            return Err("This account already has an open sign-in terminal.".into());
        }
        let page = self
            .pool_account_logins
            .get(owner)
            .map(|login| Arc::clone(&login.page))
            .ok_or("The sign-in request was closed.")?;
        let on_phone = login_page(&page).said.is_some();
        let pty = Arc::new(
            PtyHandle::spawn(SpawnConfig {
                command: command.program,
                args: command.args,
                env: command.env,
                remove_env: command.remove_env,
                cols: if on_phone { PHONE_LOGIN_COLS } else { 80 },
                rows: 24,
                cwd: gwt_config::home::user_home(),
            })
            .map_err(|error| format!("Could not open the sign-in terminal: {error}"))?,
        );
        let mut reader = pty.reader().map_err(|error| error.to_string())?;
        let (input, submitted) = mpsc::sync_channel::<SecretInput>(64);
        let writer = Arc::clone(&pty);
        std::thread::Builder::new()
            .name("pool-account-login-input".into())
            .spawn(move || {
                for text in submitted {
                    if writer.write_input(text.expose().as_bytes()).is_err() {
                        break;
                    }
                }
            })
            .map_err(|error| format!("Could not open input for the sign-in terminal: {error}"))?;
        self.pool_account_logins
            .get_mut(owner)
            .ok_or("The sign-in request was closed.")?
            .active = Some(ActivePoolAccountLogin {
            account_id: account_id.to_owned(),
            pty,
            input,
        });
        let of = owner.to_owned();
        let login_id = id.to_owned();
        let proxy = self.proxy.clone();
        let worker = std::thread::Builder::new()
            .name("pool-account-login".into())
            .spawn(move || {
                let mut bytes = [0; 8192];
                // This terminal is client-scoped and has no persistent transcript.
                while let Ok(count) = reader.read(&mut bytes) {
                    if count == 0 {
                        break;
                    }
                    let mut page = login_page(&page);
                    if let Some(said) = &mut page.said {
                        said.extend_from_slice(&bytes[..count]);
                        let over = said.len().saturating_sub(MAX_SAID_BYTES);
                        said.drain(..over);
                    }
                    proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                        page.client_id.clone(),
                        BackendEvent::PoolAccountLoginOutput {
                            login_id: login_id.clone(),
                            data_base64: base64::engine::general_purpose::STANDARD
                                .encode(&bytes[..count]),
                        },
                    )]));
                }
                drop(reader);
                proxy.send(UserEvent::PoolAccountLoginEnded {
                    client_id: of,
                    login_id,
                });
            });
        if let Err(error) = worker {
            self.close_pool_account_login(owner);
            return Err(format!("Could not stream the sign-in terminal: {error}"));
        }
        Ok(BackendEvent::PoolAccountLoginStarted {
            login_id: id.into(),
            account_id: account_id.to_owned(),
            said_base64: None,
        })
    }

    /// Nobody closes the sign-in of a phone that went away for good or was
    /// taken off the list.
    fn end_phone_login_in_time(&self, owner: &str) {
        let login = self.pool_account_logins.get(owner);
        let Some(login) = login.and_then(|login| login.active.as_ref()) else {
            return;
        };
        let pty = Arc::downgrade(&login.pty);
        let authority = self.mobile_host.authorization().clone();
        let device_id = owner.trim_start_matches("phone:").to_owned();
        let until = std::time::Instant::now() + PHONE_LOGIN_TIME;
        let _ = std::thread::Builder::new()
            .name("phone-login-end".into())
            .spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(2));
                let Some(pty) = pty.upgrade() else { return };
                let known = authority
                    .read()
                    .unwrap_or_else(PoisonError::into_inner)
                    .devices()
                    .iter()
                    .any(|device| device.id() == device_id && !device.is_revoked());
                if !known || std::time::Instant::now() >= until {
                    let _ = pty.kill();
                    return;
                }
            });
    }

    /// Open the GitHub sign-in in the same kind of terminal as an account's.
    /// A sign-in the person leaves half way changes nothing on this machine:
    /// `gh` stores the new token only at its end.
    pub(super) fn start_github_sign_in_events(
        &mut self,
        client_id: &str,
        add_permission: bool,
    ) -> Vec<OutboundEvent> {
        self.start_setup_sign_in(
            client_id,
            "github",
            Ok(gwt::setup_checks::github_login(add_permission)),
        )
    }

    /// Open the sign-in of an agent tool itself. The tool stores it at its
    /// end, so leaving half way changes nothing either.
    pub(super) fn start_tool_sign_in_events(
        &mut self,
        client_id: &str,
        tool: &str,
    ) -> Vec<OutboundEvent> {
        self.start_setup_sign_in(client_id, tool, gwt::setup_checks::tool_sign_in(tool))
    }

    fn start_setup_sign_in(
        &mut self,
        client_id: &str,
        id: &str,
        command: Result<account_homes::AccountLogin, String>,
    ) -> Vec<OutboundEvent> {
        self.close_pool_account_login(client_id);
        let login_id = uuid::Uuid::new_v4().to_string();
        self.pool_account_logins.insert(
            client_id.to_owned(),
            PoolAccountLoginTerminal::new(login_id.clone(), client_id, false),
        );
        let event = command
            .and_then(|command| self.open_login_terminal(client_id, &login_id, id, command))
            .unwrap_or_else(|message| {
                self.close_pool_account_login(client_id);
                BackendEvent::FirstRunSetupError { message }
            });
        vec![OutboundEvent::reply(client_id, event)]
    }

    pub(crate) fn close_pool_account_login(&mut self, client_id: &str) {
        if let Some(login) = self
            .pool_account_logins
            .remove(client_id)
            .and_then(|login| login.active)
        {
            let _ = login.pty.kill();
        }
    }

    pub(crate) fn pool_account_login_ended(
        &mut self,
        owner: String,
        login_id: String,
    ) -> Vec<OutboundEvent> {
        let Some(login) = self
            .pool_account_logins
            .get(&owner)
            .filter(|login| login.id == login_id)
        else {
            return Vec::new();
        };
        // The sign-ins without an account of gwt's carry the name of their tool.
        let tool = login
            .active
            .as_ref()
            .map(|login| login.account_id.clone())
            .unwrap_or_default();
        let page = login_page(&login.page);
        let (client_id, on_phone) = (page.client_id.clone(), page.said.is_some());
        drop(page);
        self.close_pool_account_login(&owner);
        let already_added = self.leave_out_a_second_sign_in(&tool);
        if on_phone {
            let over = (login_id.clone(), already_added.clone());
            self.phone_pages.over.insert(owner, over);
        }
        let finished = OutboundEvent::reply(
            client_id,
            BackendEvent::PoolAccountLoginFinished {
                login_id,
                already_added,
            },
        );
        // The CLI itself says whether this one is signed in, so the screen
        // hears that the sign-in is over only after the answer.
        let waits = environments::keeps_one_account(&tool);
        let after = waits.then(|| finished.clone());
        let proxy = self.proxy.clone();
        let noted = self.blocking_tasks.try_spawn(move || {
            environments::note_sign_in(&tool);
            if let Some(finished) = after {
                proxy.send(UserEvent::Dispatch(vec![finished]));
            }
        });
        if waits && noted.is_ok() {
            return Vec::new();
        }
        vec![finished]
    }

    /// A new account whose sign-in is already in the list goes again, and the
    /// answer names the one that stays.
    fn leave_out_a_second_sign_in(&self, account_id: &str) -> Option<String> {
        let store = environments::load().ok()?;
        let kept = store.already_added(account_id)?.id.clone();
        if let Err(error) = self.delete_pool_account(account_id) {
            tracing::warn!(%error, "a second sign-in of the same account stays in the list");
            return None;
        }
        self.schedule_sign_in_removal();
        Some(kept)
    }

    fn delete_pool_account(&self, account_id: &str) -> Result<(), String> {
        if self
            .pool_account_logins
            .values()
            .filter_map(|login| login.active.as_ref())
            .any(|login| login.account_id == account_id)
        {
            return Err("Close this account's sign-in terminal before deleting it.".into());
        }
        let projects = self.known_projects();
        environments::mutate(|store| {
            if let Some(refusal) = store.pool_delete_refusal(account_id) {
                return Err(refusal.into());
            }
            let before = store.clone();
            // The sign-in goes once no process uses it any more. The request
            // has no effect while the account is still registered, so a
            // failure below leaves nothing half done.
            if let Some(account) = store.account(account_id) {
                account_homes::request_sign_in_removal(account)?;
            }
            let deleted = store.delete_account(account_id);
            for (root, list) in lists_without_environments(&before, &projects, &deleted) {
                self.save_project_execution_environments(&root, list)
                    .map_err(std::io::Error::other)?;
            }
            // Running CLI processes may still be finishing their current turn.
            // Removing the account from the store prevents new launches with it.
            Ok(())
        })
        .map_err(|error| error.to_string())?;
        self.forget_deleted_environments(&projects);
        Ok(())
    }

    /// Remove the sign-ins of deleted accounts that no session uses any more.
    pub(super) fn schedule_sign_in_removal(&self) {
        let sessions_dir = self.sessions_dir.clone();
        if let Err(error) = self.blocking_tasks.try_spawn(move || {
            if let Err(error) = account_homes::remove_requested_sign_ins(&sessions_dir) {
                tracing::warn!(%error, "Deleted accounts' sign-ins could not be removed");
            }
        }) {
            tracing::warn!(%error, "Removing deleted accounts' sign-ins could not be scheduled");
        }
    }

    /// Drop deleted accounts from the projects that chose theirs, so the same
    /// one added again is new to them. One that loses its last account waits
    /// until it chooses again.
    fn forget_deleted_environments(&self, projects: &[KnownProject]) {
        let Ok(store) = environments::load() else {
            return;
        };
        for project in projects {
            // `projects` was read before the account went.
            let path = gwt::scheduler_prefs_path_for_repo_path(&project.root);
            let prefs = gwt::load_scheduler_prefs(&path).unwrap_or_else(|_| project.prefs.clone());
            let mut choice = prefs.environment_choice();
            let Some(known) = &mut choice.known else {
                continue;
            };
            known.retain(|id| {
                store.account(id).is_some()
                    || store
                        .environment(id)
                        .is_some_and(|environment| store.account(&environment.account_id).is_none())
            });
            if Some(&*known) == prefs.environments_known.as_ref() {
                continue;
            }
            if let Err(error) = self.save_project_environment_choice(&project.root, choice) {
                tracing::warn!(project = %project.root.display(), %error, "a deleted account stays chosen in a project");
            }
        }
    }

    fn change_project_execution_environments(
        &self,
        project_root: &Path,
        change: impl FnOnce(
            &Store,
            Vec<ProjectExecutionEnvironment>,
        ) -> Result<Vec<ProjectExecutionEnvironment>, String>,
    ) -> Result<(), String> {
        let store = environments::load().map_err(|error| error.to_string())?;
        let mut prefs =
            gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(project_root))
                .map_err(|error| error.to_string())?;
        // A saved list alone would be the project's own choice of accounts.
        let same = prefs.environments_off.is_none() && prefs.uses_same_accounts();
        if same {
            prefs.environments_off = Some(BTreeSet::new());
        }
        let (_, current) = environments::project_list(&store, &prefs);
        let list = change(&store, current)?;
        if same {
            self.save_project_environment_choice(
                project_root,
                ProjectEnvironmentChoice::of_accounts(None),
            )?;
        }
        self.save_project_execution_environments(project_root, list)
    }

    fn set_agent_execution_environments(
        &self,
        member_id: &str,
        environment_ids: &[String],
        downgrade_environment_ids: &[String],
    ) -> Result<(), String> {
        let registry = gwt::agent_registry::SessionMemberSnapshot::load()
            .map_err(|error| error.to_string())?;
        if !registry
            .registered_members()
            .iter()
            .any(|(id, _)| id == member_id)
        {
            return Err("This agent is no longer registered. Reload and try again.".into());
        }
        environments::mutate(|store| {
            Ok(store.set_agent_list_with_downgrades(
                member_id,
                environment_ids,
                downgrade_environment_ids,
            )?)
        })
        .map(|_| ())
        .map_err(|error| error.to_string())
    }

    /// Take the environment off every project's list first, then delete it,
    /// so a failure part-way never leaves a list naming a deleted environment.
    fn delete_execution_environment(&self, environment_id: &str) -> Result<(), String> {
        let store = environments::load().map_err(|error| error.to_string())?;
        if let Some(refusal) = store.delete_refusal(environment_id) {
            return Err(refusal.0);
        }
        let projects = self.known_projects();
        for (root, list) in
            lists_without_environments(&store, &projects, &[environment_id.to_string()])
        {
            self.save_project_execution_environments(&root, list)
                .map_err(|error| {
                    format!(
                        "Could not take the environment off {}: {error}",
                        root.display()
                    )
                })?;
        }
        environments::mutate(|store| Ok(store.delete_environment(environment_id)?))
            .map_err(|error| error.to_string())?;
        self.forget_deleted_environments(&projects);
        Ok(())
    }
}

/// The account is there and works. Without the note only its details say less.
fn note_phone(account_id: &str, phone: &str) {
    if let Err(error) = environments::note_phone(account_id, phone) {
        tracing::warn!(%error, "gwt could not note that an account was added from a phone");
    }
}

fn name_affected_agents(impact: &mut PoolAccountDeletionImpact, names: &HashMap<String, String>) {
    for member_id in &mut impact.agents {
        if let Some(name) = names.get(member_id) {
            member_id.clone_from(name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// mobile-remote-access AC-087: the person signs in on another page of the
    /// phone, and the sign-in waits for the next page of the same phone alone.
    #[cfg(unix)]
    #[test]
    fn a_sign_in_of_a_phone_waits_for_its_next_page() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let mut runtime = crate::app_runtime::tests::sample_runtime(temp.path(), Vec::new(), None);
        let phone = |device_id: &str| PhonePage {
            device_id: device_id.into(),
            name: "My phone".into(),
        };
        runtime.phone_pages.asked("one", phone("a"));
        let owner = runtime.phone_pages.login_of("one");
        runtime.pool_account_logins.insert(
            owner.clone(),
            PoolAccountLoginTerminal::new("login".into(), "one", true),
        );
        let script = "printf 'code please\\n'; read answer; printf 'got %s\\n' \"$answer\"";
        let command = account_homes::AccountLogin {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            env: HashMap::new(),
            remove_env: Vec::new(),
        };
        runtime
            .open_login_terminal(&owner, "login", "claude-2", command)
            .unwrap();
        let AppEventProxy::Stub(recorded) = &runtime.proxy else {
            panic!("a recording proxy");
        };
        let recorded = recorded.clone();
        let decode = |text: &str| {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(text)
                .unwrap();
            String::from_utf8_lossy(&bytes).into_owned()
        };
        let said_to = |client: &str, words: &str| {
            // test-hygiene: allow-wall-clock-deadline Hang guard only; the words of the real child process decide.
            let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
            loop {
                let mut all = String::new();
                for event in recorded.lock().unwrap().iter() {
                    let UserEvent::Dispatch(events) = event else {
                        continue;
                    };
                    for sent in events {
                        if let BackendEvent::PoolAccountLoginOutput { data_base64, .. } =
                            &sent.event
                        {
                            if matches!(&sent.target, DispatchTarget::Client(id) if id == client) {
                                all.push_str(&decode(data_base64));
                            }
                        }
                    }
                }
                if all.contains(words) {
                    return;
                }
                // test-hygiene: allow-wall-clock-deadline Hang guard only; the words of the real child process decide.
                assert!(std::time::Instant::now() < until, "{client}: {all}");
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        };
        said_to("one", "code please");
        fn ask(runtime: &mut AppRuntime, client: &str, data: &str) -> Vec<OutboundEvent> {
            let event = serde_json::json!({
                "kind": "pool_account_login_input", "login_id": "login", "data": data,
            });
            runtime.execution_environment_events(
                client,
                None,
                serde_json::from_value(event).unwrap(),
            )
        }
        // Another client can neither type into it nor see it.
        assert!(ask(&mut runtime, "computer", "wrong\n").is_empty());
        assert!(ask(&mut runtime, "computer", "").is_empty());
        runtime.phone_pages.asked("other", phone("b"));
        runtime.phone_pages.asked("two", phone("a"));
        assert!(matches!(
            ask(&mut runtime, "other", "").remove(0).event,
            BackendEvent::PoolAccountLoginFinished { .. }
        ));
        let BackendEvent::PoolAccountLoginStarted {
            said_base64: Some(said),
            ..
        } = ask(&mut runtime, "two", "").remove(0).event
        else {
            panic!("the next page goes on with it");
        };
        assert!(decode(&said).contains("code please"));
        assert!(ask(&mut runtime, "two", "right\n").is_empty());
        said_to("two", "got right");
        runtime.close_pool_account_login(&owner);
        runtime
            .phone_pages
            .over
            .insert(owner, ("login".into(), Some("claude".into())));
        let over = runtime
            .is_phone_login_there("two", "login".into())
            .remove(0);
        assert!(matches!(
            over.event,
            BackendEvent::PoolAccountLoginFinished { already_added: Some(id), .. } if id == "claude"
        ));
    }

    #[test]
    fn a_typed_secret_stays_out_of_frontend_logs() {
        let secret = "FIXTURE_ONLY";
        for event in [
            serde_json::json!({"kind": "save_copilot_account", "login": "fixture-user", "token": secret}),
            serde_json::json!({"kind": "save_api_key_account", "tool": "claude", "key": secret}),
            serde_json::json!({"kind": "pool_account_login_input", "login_id": "a", "data": secret}),
            serde_json::json!({"kind": "model_server", "action": {"kind": "add", "address": "http://localhost:1", "key": secret}}),
        ] {
            let event: FrontendEvent = serde_json::from_value(event).unwrap();
            assert!(!format!("{event:?}").contains(secret));
            assert!(super::super::frontend_user_action_log(&event).is_none());
        }
    }

    #[test]
    fn deleting_an_account_removes_its_sign_in_and_keeps_its_conversations() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (_, account) = environments::mutate(|store| {
            store.register_account("codex");
            store.add_pool_account("claude")
        })
        .unwrap();
        let home = PathBuf::from(account.credential_home.unwrap());
        let credentials = home.join(".credentials.json");
        std::fs::write(&credentials, "{}").unwrap();
        let conversation = home.join("projects/one.jsonl");
        std::fs::write(&conversation, "{}").unwrap();

        let mut runtime = super::super::tests::sample_runtime(temp.path(), Vec::new(), None);
        let (spawner, tasks) = BlockingTaskSpawner::queued();
        runtime.blocking_tasks = spawner;
        runtime.handle_frontend_event(
            "client".into(),
            FrontendEvent::DeletePoolAccount {
                account_id: account.id,
            },
        );
        super::super::tests::drain_queued_blocking_tasks(&tasks);

        assert!(!credentials.exists());
        assert!(conversation.exists());
    }

    #[test]
    fn a_person_sees_the_accounts_a_conversation_can_go_on_with() {
        let mut store = store();
        let mut add = |id: &str| {
            let mut account = store.accounts[1].clone();
            account.id = id.into();
            store.accounts.push(account);
        };
        add("codex-out");
        add("codex-2");
        add("codex-3");
        let others = |current: &str| {
            store.accounts_to_go_on_with(current, |account| account.id != "codex-out")
        };
        assert_eq!(others("codex"), ["codex-2", "codex-3"]);
        assert_eq!(others("codex-2"), ["codex", "codex-3"]);
        assert!(others("claude").is_empty());
        assert!(others("deleted").is_empty());
    }

    #[test]
    fn sessions_of_one_tool_are_told_apart() {
        let root = Some(Path::new("/home/me/Workspace/notes-app"));
        assert_eq!(
            account_session_title("Claude Code", true, None, root),
            "Project Manager · notes-app"
        );
        assert_eq!(
            account_session_title("Claude Code", false, Some(2), root),
            "Claude Code · #2 · notes-app"
        );
        assert_eq!(
            account_session_title("Claude Code", false, None, None),
            "Claude Code"
        );
    }

    #[test]
    fn deleting_the_last_pool_account_lists_affected_sessions_and_agents() {
        let mut store = store();
        store
            .set_agent_list("reviewer", &["codex".into(), "claude".into()])
            .unwrap();
        store.set_agent_list("writer", &["claude".into()]).unwrap();
        let sessions = [PoolAccountSessionView {
            id: "window".into(),
            title: "Review".into(),
            is_pm: false,
            execution_account: PoolExecutionAccountView {
                account_id: "codex".into(),
            },
            account_switches: Vec::new(),
            other_account_ids: Vec::new(),
            issue_number: None,
            project_key: None,
        }];
        let (removed, impact) = account_deletion_impact(&store, &sessions, "codex");
        assert_eq!(removed, ["codex"]);
        assert_eq!(impact.sessions, ["Review"]);
        assert_eq!(impact.agents, ["reviewer"]);
    }

    fn store() -> Store {
        let mut store = Store::default();
        store.register_account("claude");
        store.register_account("codex");
        store.register_via("claude", "hermes", None).unwrap();
        store
    }

    fn project(title: &str, tools: &[&str], saved: &[(&str, &str)]) -> KnownProject {
        let mut prefs = gwt::SchedulerPrefs::default();
        prefs.set_launch_profile_pool(
            tools
                .iter()
                .map(|tool| {
                    serde_json::from_value(serde_json::json!({ "agent_id": tool })).unwrap()
                })
                .collect(),
        );
        prefs.execution_environments = saved
            .iter()
            .map(|(environment_id, tool)| ProjectExecutionEnvironment {
                environment_id: environment_id.to_string(),
                tool: tool.to_string(),
                ..Default::default()
            })
            .collect();
        KnownProject {
            root: PathBuf::from(format!("/projects/{title}")),
            title: title.to_string(),
            key: title.to_string(),
            prefs,
        }
    }

    /// tools-and-accounts FR-055 (AC-061): a saved account of a tool gwt no
    /// longer works with is shown nowhere, and choosing others leaves it.
    #[test]
    fn a_saved_account_of_a_tool_gwt_no_longer_works_with_is_not_shown() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (tool, name) in [("qwen", "Qwen Code"), ("zcode", "ZCode")] {
            let home = tempfile::tempdir().unwrap();
            let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
            let root = home.path().join("client-work");
            std::fs::create_dir_all(&root).unwrap();
            environments::mutate(|store| {
                store.register_account("codex");
                store.register_account("muse");
                store.accounts_off.insert("muse".into());
                // As an earlier gwt saved it.
                let saved = serde_json::to_string(store)?.replace("muse", tool);
                *store = serde_json::from_str(&saved.replace("Muse Code", name))?;
                Ok(())
            })
            .unwrap();
            let store = environments::load().unwrap();
            assert!(store.account(tool).is_some());
            let path = gwt::scheduler_prefs_path_for_repo_path(&root);
            gwt::mutate_scheduler_prefs(&path, |prefs| {
                prefs.environments_known = Some(BTreeSet::from([tool.to_string()]));
            })
            .unwrap();

            save_opening_accounts(&root, vec!["codex".into()]).unwrap();
            let known = gwt::load_scheduler_prefs(&path).unwrap().environments_known;
            let both = ["codex", tool].map(str::to_string);
            assert_eq!(known, Some(BTreeSet::from(both)));

            let projects = load_known_projects(vec![(root, "Client work".into())]);
            let view = execution_environments_view(
                &store,
                &projects,
                None,
                &|_| true,
                &|_| Default::default(),
                &|_| None,
            );
            let shown: Vec<_> = view.accounts.iter().map(|row| row.id.as_str()).collect();
            assert_eq!(shown, ["codex"]);
            assert_eq!(view.project_accounts[0].accounts, ["codex"]);
            let everything = serde_json::to_string(&view).unwrap().to_lowercase();
            assert!(!everything.contains(tool), "{everything}");
        }
    }

    /// FR-021: what is chosen on the screen that opens a project is saved
    /// before it opens, and one that takes nothing new is not counted.
    #[test]
    fn a_choice_made_while_opening_a_project_is_saved_for_it() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("client-work");
        std::fs::create_dir_all(&root).unwrap();
        environments::mutate(|store| {
            store.register_account("claude");
            store.register_account("codex");
            store.add_pool_account("claude").map(|_| ())
        })
        .unwrap();
        let store = environments::load().unwrap();
        let work = store.accounts.last().unwrap().id.clone();
        let ids = |ids: &[&str]| -> Vec<String> { ids.iter().map(|id| id.to_string()).collect() };
        let path = gwt::scheduler_prefs_path_for_repo_path(&root);
        assert!(save_opening_accounts(&root, ids(&[])).is_err());
        assert!(save_opening_accounts(&root, ids(&["claude", "gone"])).is_err());
        assert!(!environments_chosen(&path));

        // tools-and-accounts FR-031: the tool's first account is left out, so
        // its environment runs on the chosen one only.
        save_opening_accounts(&root, ids(&[&work])).unwrap();
        assert!(environments_chosen(&path));
        let mut projects = load_known_projects(vec![(root, "Client work".into())]);
        let prefs = &projects[0].prefs;
        assert!(!prefs.takes_later_environments() && !prefs.uses_same_accounts());
        assert!(prefs.uses_sign_in(&work) && !prefs.uses_sign_in("claude"));
        let (_, list) = environments::project_list(&store, prefs);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].environment_id, "claude");
        assert_eq!(store.accounts_of_project(prefs), ids(&[&work]));

        projects.push(project("Garden", &["claude"], &[]));
        projects.push(project("Own list", &["claude"], &[("claude", "claude")]));
        let mut left_out = project("Without codex", &["claude"], &[]);
        left_out.prefs.environments_off = Some(BTreeSet::from(["codex".to_string()]));
        projects.push(left_out);
        let used = execution_environments_view(
            &store,
            &projects,
            None,
            &|_| true,
            &|_| Default::default(),
            &|_| None,
        );
        let used: Vec<_> = used
            .project_accounts
            .into_iter()
            .map(|project| {
                (
                    project.title,
                    project.same,
                    project.accounts,
                    project.takes_later,
                )
            })
            .collect();
        assert_eq!(
            used,
            [
                ("Client work".to_string(), false, ids(&[&work]), false),
                (
                    "Garden".into(),
                    true,
                    ids(&["claude", &work, "codex"]),
                    true
                ),
                ("Own list".into(), false, ids(&["claude", &work]), true),
                ("Without codex".into(), false, ids(&["claude", &work]), true),
            ]
        );
    }

    fn view(projects: &[KnownProject], current: Option<&str>) -> ExecutionEnvironmentsView {
        execution_environments_view(
            &store(),
            projects,
            current.map(Path::new),
            &|tool| tool != "opencode",
            &|_| environments::ToolSettings {
                path: Some("/home/.hermes/config.yaml".into()),
                values: vec![environments::ToolSetting {
                    label: "Model".into(),
                    value: "glm-4.6".into(),
                }],
            },
            &|account| (account.tool != "grok").then_some(account.tool == "claude"),
        )
    }

    #[test]
    fn a_local_model_says_what_it_can_do_and_never_shows_its_key() {
        let server: model_servers::ModelServer = serde_json::from_value(serde_json::json!({
            "id": "local:1", "name": "localhost:1234", "address": "http://localhost:1234",
            "key_end": "abcd", "model": "gone", "models": ["qwen3"], "formats": ["anthropic_messages"],
        }))
        .unwrap();
        let view =
            serde_json::to_value(model_server_view(server, &|tool| tool == "claude")).unwrap();
        assert_eq!(
            view["tools"],
            serde_json::json!([
                {"tool": "claude", "name": "Claude Code", "installed": true},
            ])
        );
        assert_eq!(view["key_end"], "abcd");
        assert!(view["not_ready"]
            .as_str()
            .unwrap()
            .contains("no longer lists"));
    }

    /// tools-and-accounts FR-034.
    #[test]
    fn a_key_of_another_company_says_whose_it_is() {
        let server: model_servers::ModelServer = serde_json::from_value(serde_json::json!({
            "id": "model-server-1", "name": "Z.ai …1234", "company": "zai", "key_end": "1234",
            "model": "glm-5.4", "models": ["glm-5.4"],
        }))
        .unwrap();
        let view =
            serde_json::to_value(model_server_view(server, &|tool| tool == "claude")).unwrap();
        assert_eq!(view["company"]["name"], "Z.ai");
        assert_eq!(view["company"]["product"], "GLM");
        assert_eq!(view["tools"][0]["tool"], "claude");
        assert_eq!(view["tools"][1]["tool"], "codex");
        assert!(view.get("given_name").is_none());
        assert!(view.get("not_ready").is_none());
        assert!(place("", Some("someone-else")).is_err());
        assert!(matches!(
            place("", Some("zai")),
            Ok(model_servers::Place::Company(OtherCompany::ZAi))
        ));
    }

    // Issue #7841 AC-1: each account says whether it is signed in, and says
    // so when gwt cannot tell.
    // agents-and-environments-screens AC-008.
    #[test]
    fn tools_gwt_cannot_check_are_named() {
        let named = view(&[], None).tools_without_hooks;
        assert!(named.iter().any(|item| item == "gh"), "{named:?}");
        for tool in ["claude", "codex", "grok", "agy"] {
            assert!(!named.iter().any(|item| item == tool), "{tool}: {named:?}");
        }
    }

    #[test]
    fn each_account_reports_its_sign_in_state() {
        let mut store = store();
        store.register_account("grok");
        let view = execution_environments_view(
            &store,
            &[],
            None,
            &|_| true,
            &|_| environments::ToolSettings::default(),
            &|account| (account.tool != "grok").then_some(account.tool == "claude"),
        );
        let states: Vec<_> = view
            .accounts
            .iter()
            .map(|account| (account.id.as_str(), account.sign_in))
            .collect();
        assert_eq!(
            states,
            [
                ("claude", AccountSignInView::SignedIn),
                ("codex", AccountSignInView::SignedOut),
                ("grok", AccountSignInView::Unknown),
            ]
        );
    }

    #[test]
    fn a_launch_names_its_environment_its_place_and_why_earlier_ones_are_not_used() {
        let wizard = |saved: &[(&str, &str)], tool: &str| {
            let project = project("gwt", &["claude", "codex"], saved);
            launch_wizard_environment_view(&store(), &project.prefs, tool, &|tool| tool != "hermes")
        };

        // The head of the list has nothing ahead of it.
        let head = wizard(&[], "claude").unwrap();
        assert_eq!(head.name, "Claude Code 1");
        assert_eq!(head.via_tool_name, "Claude Code");
        assert_eq!((head.priority, head.list_len), (Some(1), 2));
        assert!(head.skipped.is_empty());
        assert!(head.note.contains("First"), "{}", head.note);

        // A later entry names every entry ahead of it with its reason.
        let saved = [
            ("claude:hermes", "hermes"),
            ("claude", "claude"),
            ("codex", "codex"),
        ];
        let third = wizard(&saved, "codex").unwrap();
        assert_eq!((third.priority, third.list_len), (Some(3), 3));
        assert!(third.note.contains("3 of 3"), "{}", third.note);
        let skipped: Vec<_> = third
            .skipped
            .iter()
            .map(|entry| (entry.priority, entry.name.as_str()))
            .collect();
        assert_eq!(
            skipped,
            [
                (1, "Claude Code 1 (via Hermes Agent)"),
                (2, "Claude Code 1")
            ]
        );
        assert!(third.skipped[0].reason.contains("not installed"));
        assert!(third.skipped[1].reason.contains("Codex was chosen"));

        // A tool off the list still launches, and says so.
        let off = wizard(&[("claude", "claude")], "codex").unwrap();
        assert_eq!((off.priority, off.list_len), (None, 1));
        assert_eq!(off.name, "Codex 1");
        assert!(off.note.contains("Not on this project's list"));
        assert!(off.skipped.is_empty());

        // A tool with no environment anywhere shows nothing.
        assert!(wizard(&[], "my-custom-agent").is_none());
        assert!(wizard(&[("claude", "claude")], "openclaw").is_none());
    }

    #[test]
    fn each_environment_says_what_can_be_done_to_it_and_why_not() {
        let view = view(&[], None);
        let by_id = |id: &str| view.environments.iter().find(|e| e.id == id).unwrap();

        let own = by_id("claude");
        assert_eq!(own.kind, environments::EnvironmentKind::Set);
        assert_eq!(own.account_name, "Claude Code 1");
        assert_eq!(own.via_tool_name, "Claude Code");
        assert!(own
            .delete_blocked_reason
            .as_deref()
            .unwrap()
            .contains("account is deleted"));
        assert!(own.runtime_read_only_reason.is_none() && own.tool_settings.is_none());

        // Saved for a tool gwt no longer works with: kept, and not shown.
        assert!(store().environment("claude:hermes").is_some());
        assert_eq!(view.environments.len(), 2);
        assert!(view.project.is_none());
    }

    #[test]
    fn the_project_manager_list_is_shown_with_or_without_an_open_project() {
        let names = |view: &ExecutionEnvironmentsView| -> Vec<String> {
            view.pm
                .entries
                .iter()
                .map(|entry| entry.name.clone().unwrap())
                .collect()
        };
        let unsaved = view(&[], None);
        assert!(!unsaved.pm.saved);
        assert_eq!(names(&unsaved), ["Claude Code 1", "Codex 1"]);

        let mut store = store();
        store
            .set_pm_list(&["claude:hermes".to_string(), "codex".to_string()])
            .unwrap();
        let saved = execution_environments_view(
            &store,
            &[project("alpha", &["codex"], &[])],
            Some(Path::new("/projects/alpha")),
            &|_| true,
            &|_| environments::ToolSettings::default(),
            &|_| None,
        );
        assert!(saved.pm.saved);
        assert_eq!(
            names(&saved),
            ["Codex 1"],
            "a tool gwt no longer works with is left out"
        );
    }

    #[test]
    fn an_environment_lists_the_projects_that_use_it_with_their_priority() {
        let projects = [
            project("alpha", &["codex", "claude"], &[]),
            project(
                "beta",
                &["codex"],
                &[("claude:hermes", "hermes"), ("codex", "codex")],
            ),
        ];
        let view = view(&projects, Some("/projects/alpha"));
        let users = |id: &str| -> Vec<(String, usize)> {
            view.environments
                .iter()
                .find(|environment| environment.id == id)
                .unwrap()
                .projects
                .iter()
                .map(|project| (project.title.clone(), project.priority))
                .collect()
        };
        assert_eq!(
            users("codex"),
            [("alpha".to_string(), 1), ("beta".to_string(), 2)]
        );
        assert_eq!(users("claude"), [("alpha".to_string(), 2)]);

        // The open project's list is the one it launches with today.
        let list = view.project.unwrap();
        assert!(!list.saved);
        let names: Vec<_> = list
            .entries
            .iter()
            .map(|entry| entry.name.as_deref())
            .collect();
        assert_eq!(names, [Some("Codex 1"), Some("Claude Code 1")]);
    }

    /// runtime-environment-model FR-015: a choice made before keeps what it
    /// leaves out.
    #[test]
    fn a_project_shows_what_it_uses_of_this_computer() {
        let mut new = project("new", &["codex"], &[]);
        new.prefs.environments_off = Some(BTreeSet::from(["claude".to_string()]));
        let shown = view(std::slice::from_ref(&new), Some("/projects/new"))
            .project
            .unwrap();
        assert!(shown.saved && !shown.same && shown.takes_later);
        let ids: Vec<_> = shown
            .entries
            .iter()
            .map(|entry| entry.environment_id.as_str())
            .collect();
        assert_eq!(ids, ["codex"]);
        assert!(lists_without_environments(&store(), &[new], &["codex".into()]).is_empty());
    }

    /// Issue #4777 AC-DK1 and AC-DK2.
    #[test]
    fn a_projects_docker_values_belong_to_their_entry() {
        use gwt_agent::DockerLifecycleIntent::Restart;
        let current = project("saved", &[], &[("claude", "claude"), ("codex", "codex")])
            .prefs
            .execution_environments;
        let docker = |list: &[ProjectExecutionEnvironment]| -> Vec<_> {
            list.iter()
                .map(|entry| {
                    (
                        entry.environment_id.clone(),
                        entry.docker_service.clone(),
                        entry.docker_lifecycle_intent,
                    )
                })
                .collect()
        };
        let set = |list, id: &str, service: Option<&str>, lifecycle| {
            project_list_with_docker(list, id, Some(service.map(str::to_string)), Some(lifecycle))
        };
        let saved = set(current.clone(), "codex", Some("app"), Some(Restart)).unwrap();
        let claude = ("claude".to_string(), None, None);
        let codex = ("codex".to_string(), Some("app".to_string()), Some(Restart));
        assert_eq!(docker(&saved), [claude.clone(), codex.clone()]);

        // A lifecycle has no meaning without a service.
        let cleared = set(saved, "codex", None, Some(Restart)).unwrap();
        assert_eq!(docker(&cleared), docker(&current));
        assert!(set(current.clone(), "gone", Some("app"), None)
            .unwrap_err()
            .contains("no longer"));

        // Lists saved before these values existed read and write unchanged.
        let old = serde_json::json!([
            {"environment_id": "claude", "tool": "claude"},
            {"environment_id": "codex", "tool": "codex"},
        ]);
        let read: Vec<ProjectExecutionEnvironment> = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(read, current);
        assert_eq!(serde_json::to_value(&read).unwrap(), old);
    }

    #[test]
    fn deleting_an_environment_takes_it_off_every_project_that_lists_it() {
        let projects = [
            project(
                "saved",
                &[],
                &[("claude:hermes", "hermes"), ("codex", "codex")],
            ),
            project("unsaved", &["hermes", "claude"], &[]),
            project("only", &[], &[("claude:hermes", "hermes")]),
            project("unrelated", &["codex"], &[]),
        ];
        let changed = lists_without_environments(&store(), &projects, &["claude:hermes".into()]);
        let changed: Vec<_> = changed
            .iter()
            .map(|(root, list)| {
                let ids: Vec<_> = list
                    .iter()
                    .map(|entry| entry.environment_id.as_str())
                    .collect();
                (root.file_name().unwrap().to_str().unwrap(), ids)
            })
            .collect();
        assert_eq!(
            changed,
            [("saved", vec!["codex"]), ("unsaved", vec!["claude"])]
        );
    }
}
