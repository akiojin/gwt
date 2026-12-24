//! Home's work list (#8152): the Issue sessions of every open project, the
//! Issues that stopped, and the ones next in line.

use std::time::{Duration, Instant};

use gwt::{protocol::HomePmView, HomeIssueView, HomeSessionView, MonitorInboxState};

use super::*;

/// How many Issues in line the list shows.
const NEXT: usize = 3;
/// How long theme names are good for. Reading them costs GitHub requests.
const THEMES_KEPT: Duration = Duration::from_secs(15 * 60);

#[derive(Debug)]
pub(crate) struct ProjectThemes {
    asked: Instant,
    by_issue: HashMap<u64, String>,
}

impl ProjectThemes {
    pub(super) fn known(by_issue: HashMap<u64, String>) -> Self {
        Self {
            asked: Instant::now(),
            by_issue,
        }
    }
}

pub(crate) type KnownThemes = Arc<Mutex<HashMap<PathBuf, ProjectThemes>>>;

pub(super) fn remember_themes(
    known: &KnownThemes,
    project_root: &Path,
    view: &gwt::themes::ThemesView,
) {
    let by_issue = view
        .themes
        .iter()
        .flat_map(|theme| {
            theme
                .issues
                .iter()
                .filter(|issue| issue.in_repository)
                .map(|issue| (issue.number, theme.title.clone()))
        })
        .collect();
    lock(known).insert(project_root.to_path_buf(), ProjectThemes::known(by_issue));
}

fn lock(known: &KnownThemes) -> std::sync::MutexGuard<'_, HashMap<PathBuf, ProjectThemes>> {
    known
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn stopped(state: MonitorInboxState) -> bool {
    matches!(
        state,
        MonitorInboxState::LaunchFailed
            | MonitorInboxState::AgentFailed
            | MonitorInboxState::NeedsHuman
    )
}

impl AppRuntime {
    /// Answer with what is known now. Theme names that were never read, or a
    /// while ago, are read after that, for the next time Home asks.
    pub(super) fn home_sessions_events(
        &self,
        client_id: ClientId,
        request_id: u64,
    ) -> Vec<OutboundEvent> {
        let (mut sessions, stopped, next, roots) = self.home_work();
        let known = Arc::clone(&self.known_themes);
        let client_factory = Arc::clone(&self.issue_client_factory);
        let proxy = self.proxy.clone();
        let reply_client = client_id.clone();
        let spawn = self.blocking_tasks.try_spawn(move || {
            if let Ok(roster) = gwt::agent_registry::SessionMemberSnapshot::load() {
                for session in &mut sessions {
                    session.agent.avatar = roster.avatar_of(&session.agent.name);
                }
            }
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                &reply_client,
                BackendEvent::HomeSessions {
                    request_id,
                    sessions,
                    stopped,
                    next,
                    unreadable: Vec::new(),
                },
            )]));
            for root in roots {
                refresh_themes(&known, &root, &client_factory);
            }
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(_) => {
                let (sessions, stopped, next, _) = self.home_work();
                vec![OutboundEvent::reply(
                    client_id,
                    BackendEvent::HomeSessions {
                        request_id,
                        sessions,
                        stopped,
                        next,
                        unreadable: Vec::new(),
                    },
                )]
            }
        }
    }

    /// The sessions, the newest first, the stopped Issues, the next ones, and
    /// the projects they are of. PMs are not among them. Reads no file.
    #[allow(clippy::type_complexity)]
    fn home_work(
        &self,
    ) -> (
        Vec<HomeSessionView>,
        Vec<HomeIssueView>,
        Vec<HomeIssueView>,
        Vec<PathBuf>,
    ) {
        let mut sessions: Vec<(u64, HomeSessionView)> = Vec::new();
        let (mut held, mut next, mut roots) = (Vec::new(), Vec::new(), Vec::new());
        for tab in self.listed_tabs() {
            let Some(key) = self.project_key_for_tab(&tab.id) else {
                continue;
            };
            let theme = |number: u64| {
                lock(&self.known_themes)
                    .get(&tab.project_root)?
                    .by_issue
                    .get(&number)
                    .cloned()
            };
            let mut shown = HashSet::new();
            for window in &tab.workspace.persisted().windows {
                let Some(number) = window.linked_issue_number else {
                    continue;
                };
                if window.is_pm || !crate::runtime_support::window_is_agent_pane(window) {
                    continue;
                }
                shown.insert(number);
                let id = combined_window_id(&tab.id, &window.id);
                let started = window.runtime_started_at_ms.unwrap_or_default();
                sessions.push((
                    started,
                    HomeSessionView {
                        project_key: key.to_string(),
                        project_name: tab.title.clone(),
                        issue_number: Some(number),
                        title: window
                            .purpose_title
                            .clone()
                            .unwrap_or_else(|| window.title.clone()),
                        theme: theme(number),
                        agent: HomePmView {
                            name: window
                                .agent_name
                                .clone()
                                .or_else(|| window.agent_id.clone())
                                .unwrap_or_default(),
                            avatar: Default::default(),
                        },
                        state: self.window_status(&id).unwrap_or(window.status),
                        window_id: Some(id),
                        updated_at: (started > 0)
                            .then(|| {
                                gwt_core::timestamp::UtcTimestamp::from_unix_seconds(
                                    (started / 1000) as i64,
                                )
                            })
                            .flatten()
                            .map(|at| at.to_rfc3339()),
                    },
                ));
            }
            let positions = self
                .knowledge_monitor_snapshot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .queue_positions(&tab.project_root);
            let inbox = self
                .project_state_for_root(&tab.project_root)
                .map(|state| state.issue_monitor_inbox_cache.borrow());
            let inbox = inbox.iter().flat_map(|inbox| inbox.iter().flatten());
            for item in inbox.filter(|item| !shown.contains(&item.issue.number)) {
                let number = item.issue.number;
                let view = |position, reason| HomeIssueView {
                    project_key: key.to_string(),
                    project_name: tab.title.clone(),
                    issue_number: number,
                    title: item.issue.title.clone(),
                    theme: theme(number),
                    position,
                    reason,
                };
                if stopped(item.state) {
                    held.push(view(None, item.error_message.clone()));
                } else if let (MonitorInboxState::Queued, Some(position)) =
                    (item.state, positions.get(&number))
                {
                    next.push(view(Some(*position), None));
                }
            }
            roots.push(tab.project_root.clone());
        }
        sessions.sort_by_key(|(started, _)| std::cmp::Reverse(*started));
        next.sort_by_key(|issue| issue.position);
        next.truncate(NEXT);
        let sessions: Vec<_> = sessions.into_iter().map(|(_, session)| session).collect();
        (sessions, held, next, roots)
    }
}

/// Read the theme names of one project unless they were read a short while
/// ago. A project without a GitHub repository, or a refusal, has none.
fn refresh_themes(known: &KnownThemes, root: &Path, client_factory: &RuntimeIssueClientFactory) {
    {
        let mut known = lock(known);
        let entry = known.get_mut(root);
        if entry
            .as_ref()
            .is_some_and(|themes| themes.asked.elapsed() < THEMES_KEPT)
        {
            return;
        }
        // Claimed before the request, so that a second one is not sent.
        match entry {
            Some(themes) => themes.asked = Instant::now(),
            None => {
                known.insert(root.to_path_buf(), ProjectThemes::known(HashMap::new()));
            }
        }
    }
    match super::themes::theme_request(root, client_factory, None) {
        Ok(view) => remember_themes(known, root, &view),
        Err(refusal) => tracing::debug!(reason = %refusal.0, "the themes could not be read"),
    }
}
