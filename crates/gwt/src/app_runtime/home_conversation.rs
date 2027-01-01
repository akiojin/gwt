//! Issue #7639 (SPEC #7007 T-021): the Home conversation.
//!
//! Home talks to the PM of every open project from the Hub connection. The
//! decisions are each project's gwtd decision queue (Issue #7742): answering
//! or deferring one is a queue operation, and gwtd delivers the answer to the
//! waiting sessions. A free-form message travels the PM pane input path that
//! the project page uses. The Hub client names a project, never a session or
//! a window: the host resolves the rest from the project.

use std::sync::{Arc, Mutex, PoisonError};

use super::{overall_pm::read_held, *};
use gwt::{
    pm_conversation::PmConversationReader,
    pm_current::WaitingQueue,
    pm_registry,
    pm_words::{Begun, PmWords},
    protocol::HomePmView,
};
use gwt_core::repo_hash::ProjectKey;

const NO_PM: &str =
    "No Project Manager is running for this project. Open the project, then try again.";
const NOT_OPEN: &str = "This project is not open. Open it from Projects, then try again.";
const UNSURE: &str = "gwt could not tell whether the PM got this. Look in the PM's terminal before you send it again.";
const PM_CHANGED: &str = "Project Manager changed while preparing attachments.";
const QUEUE_UNREADABLE: &str = "The decision queue could not be read.";

fn home_pm(
    open_projects: &[gwt_core::repo_hash::ProjectKey],
) -> std::io::Result<Option<HomePmView>> {
    let designation = gwt::first_run_setup::load_designation()?;
    let roster = gwt::agent_registry::SessionMemberSnapshot::load()?;
    Ok(roster
        .home_pm(designation, open_projects)
        .map(|(name, avatar)| HomePmView { name, avatar }))
}

impl AppRuntime {
    /// Read the decisions every open project's PM is waiting on. A project's
    /// page reads its own project alone (`only`).
    pub(super) fn load_home_conversation_events(
        &self,
        client_id: ClientId,
        request_id: u64,
        only: Option<&str>,
        history: std::collections::BTreeMap<String, String>,
        all_before: Option<String>,
        answers: gwt_core::decision_queue::AnswerSearch,
    ) -> Vec<OutboundEvent> {
        let proxy = self.proxy.clone();
        let reply_client = client_id.clone();
        self.read_home_conversation(
            request_id,
            only,
            history,
            all_before,
            answers,
            move |event| {
                proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                    &reply_client,
                    event,
                )]));
            },
        )
        .map(|event| OutboundEvent::reply(&client_id, event))
        .into_iter()
        .collect()
    }

    /// Read it on a worker and hand it to `reply`. A read that cannot start
    /// returns what is known without it.
    pub(super) fn read_home_conversation(
        &self,
        request_id: u64,
        only: Option<&str>,
        history: std::collections::BTreeMap<String, String>,
        all_before: Option<String>,
        answers: gwt_core::decision_queue::AnswerSearch,
        reply: impl FnOnce(BackendEvent) + Send + 'static,
    ) -> Option<BackendEvent> {
        let tabs = || {
            self.listed_tabs().filter(|tab| {
                only.is_none_or(|only| {
                    self.project_key_for_tab(&tab.id)
                        .is_some_and(|key| key.as_str() == only)
                })
            })
        };
        let overall = match only {
            Some(_) => None,
            None => self.overall_home_request(all_before),
        };
        let in_project = only.is_some();
        let open_projects: Vec<_> = tabs()
            .filter_map(|tab| self.project_key_for_tab(&tab.id).cloned())
            .collect();
        let projects: Vec<_> = tabs()
            .filter_map(|tab| {
                let pm_session = self.pm_session_for_root(&tab.project_root);
                let pm_available = pm_session.is_some();
                let pm_window = pm_session.and_then(|session| {
                    self.live_pm_window_id(session)
                        .or_else(|| self.pm_window_between_accounts(tab, session))
                });
                let pm_limit = match &pm_window {
                    Some(window) => self.window_quota_wait(window),
                    None => self.pm_start_waits(&tab.project_root),
                };
                let pm_hold = if pm_limit.is_some() {
                    None
                } else {
                    self.pm_hold(&tab.project_root, pm_window.as_deref())
                };
                let reader = self
                    .project_state_for_root(&tab.project_root)
                    .map(|state| std::sync::Arc::clone(&state.pm_conversation_reader));
                let words = self
                    .project_state_for_root(&tab.project_root)
                    .map(|state| std::sync::Arc::clone(&state.pm_words));
                let working = pm_limit.is_none()
                    && pm_window.as_deref().is_some_and(|window| {
                        self.window_status(window) == Some(WindowProcessStatus::Running)
                    });
                let session = pm_session.cloned();
                Some((
                    self.project_key_for_tab(&tab.id)?.to_string(),
                    tab.title.clone(),
                    tab.project_root.clone(),
                    pm_available,
                    (pm_window, pm_limit, pm_hold),
                    (words, working, session),
                    (
                        reader,
                        self.own_checks_of(&tab.project_root),
                        self.asking_agents_of(tab),
                    ),
                ))
            })
            .collect();
        let sessions_dir = self.sessions_dir.clone();
        let spawn = self.blocking_tasks.try_spawn_reading(move || {
            let mut projects: Vec<_> = projects
                .into_iter()
                .map(
                    |(
                        project_key,
                        title,
                        root,
                        pm_available,
                        (pm_window, pm_limit, pm_hold),
                        (words, working, pm_session),
                        (reader, checks, asking),
                    )| {
                        let mut project = gwt::HomeProjectConversationView::from_queue(
                            project_key,
                            title,
                            pm_available,
                            gwt::pm_current::load_decisions_with(&root, &answers)
                                .ok_or_else(|| QUEUE_UNREADABLE.to_string()),
                        );
                        gwt::pm_pictures::note(&project.project_key, &root);
                        if !in_project {
                            project.trim_for_home();
                        } else {
                            project.pm_present = gwt::pm_current::PmPresent::read(
                                &root,
                                gwt_core::timestamp::UtcTimestamp::now(),
                            );
                        }
                        project.checks = checks;
                        project.asking =
                            WaitingQueue::of(&project.decisions, project.waiting_count)
                                .without_its_own(asking);
                        project.pm_window_id = pm_window;
                        project.pm_limit = pm_limit;
                        project.pm_hold = pm_hold;
                        // The registration also identifies stopped sessions whose
                        // saved output is still part of the Home conversation.
                        let prefs = pm_registry::load_pm_prefs(
                            &pm_registry::pm_prefs_path_for_repo_path(&root),
                        )
                        .ok();
                        if let Some(hold) = &mut project.pm_hold {
                            hold.explain(
                                prefs.as_ref().and_then(|prefs| prefs.start_block.clone()),
                            );
                        }
                        let registration = prefs.map(|prefs| {
                            let registration = prefs.registration.clone();
                            project.new_conversations = prefs.conversation_breaks();
                            registration
                        });
                        let mut goes_on_from = None;
                        let conversation = reader.and_then(|reader| {
                            let registration = registration??;
                            let id = registration.session_id;
                            let session =
                                gwt_agent::Session::load(&sessions_dir.join(format!("{id}.toml")))
                                    .ok()?;
                            if session.id != id {
                                return None;
                            }
                            project.pm_interrupted = matches!(
                                session.status,
                                gwt_agent::AgentStatus::Stopped
                                    | gwt_agent::AgentStatus::Interrupted
                            );
                            let mut reader = reader.lock().unwrap_or_else(PoisonError::into_inner);
                            // The page comes last, so that no message is
                            // taken as read before it is on it.
                            if let Some(words) = &words {
                                if lock(words).has_unread() {
                                    let said = reader.read_for_session(&session).messages;
                                    lock(words).read_in(&session.id, &said);
                                }
                            }
                            let page = reader.read_chat_page(
                                &session,
                                history.get(&project.project_key).map(String::as_str),
                            );
                            // A person who breaks a turn off leaves the window
                            // as it was.
                            project.pm_working = working && !reader.was_broken_off(&session);
                            if let Some(words) = &words {
                                lock(words).read_in(&session.id, &page.latest.messages);
                                goes_on_from = session
                                    .carries_on()
                                    .map(|from| (from, session.account_switches.len()));
                            }
                            Some(page)
                        });
                        project.conversation = conversation;
                        if let Some(words) = words {
                            let session = pm_session.as_deref();
                            let ended = lock(&words).ended_sessions(session);
                            for id in ended {
                                // What that session read before it ended counts.
                                let path = sessions_dir.join(format!("{id}.toml"));
                                if let Ok(ended) = gwt_agent::Session::load(&path) {
                                    let said = PmConversationReader::default()
                                        .read_for_session(&ended)
                                        .messages;
                                    let mut words = lock(&words);
                                    words.read_in(&id, &said);
                                    // At a limit gwt asks the next account
                                    // for what this one left open.
                                    let is_next = |(from, switches): &(String, usize)| {
                                        *from == id && *switches > ended.account_switches.len()
                                    };
                                    let next = goes_on_from.as_ref().is_some_and(is_next);
                                    if let Some(to) = session.filter(|_| next) {
                                        words.carry_over(&id, to);
                                    }
                                }
                            }
                            let words = lock(&words);
                            project.sent = words.unread(session);
                            project.names = words.names();
                        }
                        project
                    },
                )
                .collect();
            read_held(&mut projects);
            let all = overall.map(|request| Box::new(request.read(&mut projects)));
            reply(BackendEvent::HomeConversation {
                request_id,
                pm: home_pm(&open_projects).ok(),
                projects,
                all,
            });
        });
        // A read that never started: answer with what is known without it, so
        // the client is not left waiting on this request.
        spawn.err().map(|error| BackendEvent::HomeConversation {
            request_id,
            pm: None,
            projects: tabs()
                .filter_map(|tab| {
                    Some(gwt::HomeProjectConversationView::from_queue(
                        self.project_key_for_tab(&tab.id)?.to_string(),
                        tab.title.clone(),
                        self.pm_session_for_root(&tab.project_root).is_some(),
                        Err(error.clone()),
                    ))
                })
                .collect(),
            all: None,
        })
    }

    /// The merged tasks of a project that wait for the person's own checks.
    pub(super) fn own_checks_of(&self, root: &Path) -> Vec<gwt::OwnChecksView> {
        let Some(state) = self.project_state_for_root(root) else {
            return Vec::new();
        };
        let inbox = state.scheduler_inbox_cache.borrow();
        inbox
            .iter()
            .flatten()
            .filter(|item| item.own_checks > 0)
            .map(|item| gwt::OwnChecksView {
                issue_number: item.issue.number,
                title: item.issue.title.clone(),
                count: item.own_checks,
            })
            .collect()
    }

    /// Whether a window that waits needs the person (decision-queue FR-019).
    pub(super) fn window_asks_the_person(&self, id: &str) -> bool {
        self.asked_of_the_person(id).is_some()
    }

    /// What a window that waits needs from the person: an answer, its tool
    /// signed in to again, or an account that can take the work on.
    /// `Some(None)` is a question its tool does not name.
    /// With a usage limit, on the way to another account, or after an error
    /// that passes, gwt goes on by itself.
    fn asked_of_the_person(&self, id: &str) -> Option<Option<String>> {
        use gwt::pm_hold::{of_waiting_window, PmHold};
        let detail = self.window_details.get(id).map(String::as_str);
        if detail.is_some_and(|detail| {
            gwt::pm_limit::from_status_detail(detail).is_some()
                || detail.ends_with(gwt::pm_hold::GOES_ON_BY_ITSELF)
        }) {
            return None;
        }
        match of_waiting_window(detail) {
            PmHold::Asking { detail } => Some(detail),
            PmHold::SignedOut { tool } => Some(Some(format!("Sign in to {tool} again"))),
            PmHold::NoAccount { detail } => Some(Some(format!("It cannot go on: {detail}"))),
            _ => None,
        }
    }

    /// The agents of a project that wait in their terminal for the person's
    /// answer. The PM asks in its chat, and what gwt goes on with by itself (a
    /// quota, another account) asks for nothing.
    pub(super) fn asking_agents_of(&self, tab: &ProjectTabRuntime) -> Vec<gwt::AskingAgentView> {
        let state = self.project_state_for_tab(&tab.id);
        let inbox = state.map(|state| state.scheduler_inbox_cache.borrow());
        let inbox = inbox.as_ref().and_then(|inbox| inbox.as_deref());
        let windows = tab.workspace.persisted().windows.iter();
        windows
            .filter(|window| crate::runtime_support::window_is_agent_pane(window))
            .filter_map(|window| {
                let id = combined_window_id(&tab.id, &window.id);
                let status = self.window_status(&id).unwrap_or(window.status);
                if status != WindowProcessStatus::Waiting
                    || self.window_is_pm(&tab.project_root, &id, window)
                {
                    return None;
                }
                let detail = self.asked_of_the_person(&id)?;
                let issue = window.linked_issue_number.and_then(|number| {
                    let mut items = inbox.unwrap_or_default().iter();
                    items.find(|item| item.issue.number == number)
                });
                let own = || window.purpose_title.clone();
                Some(gwt::AskingAgentView {
                    issue_number: window.linked_issue_number,
                    title: issue
                        .map(|item| item.issue.title.clone())
                        .or_else(own)
                        .unwrap_or_else(|| window.title.clone()),
                    detail,
                    session_id: window.session_id.clone(),
                    window_id: id,
                })
            })
            .collect()
    }

    /// Why the PM of this project does not answer, when it is not its quota.
    /// The reason of a refused start is read with the conversation.
    pub(super) fn pm_hold(
        &self,
        root: &Path,
        window: Option<&str>,
    ) -> Option<gwt::pm_hold::PmHold> {
        use gwt::pm_hold::{self, PmHold};
        let Some(window) = window else {
            let starting = self.project_state_for_root(root).is_some_and(|state| {
                self.starts_a_pm(state)
                    || self.pending_startup_pm_tabs.contains(&state.context.tab_id)
                    || self.pm_waits_for_agent_update(&state.context.tab_id)
            });
            return Some(if starting {
                PmHold::Starting
            } else {
                PmHold::Stopped { block: None }
            });
        };
        match self.window_status(window)? {
            WindowProcessStatus::Starting => Some(PmHold::Starting),
            WindowProcessStatus::Waiting => Some(pm_hold::of_waiting_window(
                self.window_details.get(window).map(String::as_str),
            )),
            _ => None,
        }
    }

    /// The window of a PM on its way to another account. It has its next session
    /// already, and the agent of that session is not known yet.
    fn pm_window_between_accounts(&self, tab: &ProjectTabRuntime, session: &str) -> Option<String> {
        let window = self.project_window_of_session(self.project_key_for_tab(&tab.id)?, session)?;
        self.pm_waits_to_resume(&window).then_some(window)
    }

    /// Whether gwt goes on with this PM by itself, so that what is said
    /// meanwhile has to be kept: no terminal takes it. On the way to another
    /// account the terminal of the one before is gone already.
    fn pm_waits_to_resume(&self, window: &str) -> bool {
        use gwt::pm_hold::{of_waiting_window, PmHold};
        self.window_status(window) == Some(WindowProcessStatus::Waiting)
            && (self.window_quota_wait(window).is_some()
                || matches!(
                    of_waiting_window(self.window_details.get(window).map(String::as_str)),
                    PmHold::NoAccount { .. } | PmHold::Starting
                ))
    }

    /// Issue #7654: count the waiting decisions of every open project's queue
    /// for a project page. Only the queues are read, never a conversation.
    pub(super) fn decision_counts_events(
        &self,
        client_id: ClientId,
        request_id: u64,
    ) -> Vec<OutboundEvent> {
        let projects: Vec<_> = self
            .listed_tabs()
            .filter_map(|tab| {
                Some((
                    self.project_key_for_tab(&tab.id)?.to_string(),
                    tab.project_root.clone(),
                    self.own_checks_of(&tab.project_root).len(),
                    self.asking_agents_of(tab),
                ))
            })
            .collect();
        let proxy = self.proxy.clone();
        let reply_client = client_id.clone();
        let spawn = self.blocking_tasks.try_spawn_reading(move || {
            // The overall PM's own question waits like those of a project.
            let own = gwt::overall_pm::enabled()
                .then(gwt::overall_pm::home_root)
                .filter(|root| gwt_core::decision_queue::queue_path(root).exists())
                .map(|root| (gwt::overall_pm::project_key(&root), root, 0, Vec::new()));
            let projects = projects
                .into_iter()
                .chain(own)
                .map(|(project_key, root, checks_count, asking)| {
                    let queue = gwt::pm_current::waiting_queue(&root);
                    gwt::DecisionCountView {
                        project_key,
                        checks_count,
                        waiting_count: queue.as_ref().map(|queue| queue.count),
                        asking_count: queue.unwrap_or_default().without_its_own(asking).len(),
                    }
                })
                .collect();
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                &reply_client,
                BackendEvent::DecisionCounts {
                    request_id,
                    projects,
                },
            )]));
        });
        match spawn {
            Ok(()) => Vec::new(),
            // Unknown counts, so the page keeps showing none rather than zero.
            Err(_) => vec![OutboundEvent::reply(
                &client_id,
                BackendEvent::DecisionCounts {
                    request_id,
                    projects: Vec::new(),
                },
            )],
        }
    }

    /// Issue #7742: answer (`Some`) or defer (`None`) one decision of an open
    /// project, or of the overall PM's own, from Home. No PM has to be running:
    /// the queue is the project's.
    pub(super) fn home_decision_events(
        &self,
        client_id: ClientId,
        project_key: &str,
        request_id: u64,
        decision_id: String,
        request: super::pm_chat::DecisionRequest,
    ) -> Vec<OutboundEvent> {
        let root = self.tabs.iter().find_map(|tab| {
            (self.project_key_for_tab(&tab.id)?.as_str() == project_key)
                .then(|| tab.project_root.clone())
        });
        // The overall PM's place is open only while it runs, but Home shows its
        // question whenever it is on.
        let root = root.or_else(|| {
            let home = gwt::overall_pm::home_root();
            (gwt::overall_pm::enabled() && gwt::overall_pm::project_key(&home) == project_key)
                .then_some(home)
        });
        let Some(root) = root else {
            return vec![OutboundEvent::reply(
                &client_id,
                BackendEvent::DecisionResult {
                    id: project_key.to_owned(),
                    request_id,
                    decision_id,
                    action: request.action().to_owned(),
                    ok: false,
                    error: Some(NOT_OPEN.to_owned()),
                    sure: None,
                    decisions: None,
                },
            )];
        };
        // The Hub connection belongs to no project, so its reply is not
        // scoped to one.
        self.run_decision_request(
            self.proxy.clone(),
            root,
            client_id,
            project_key,
            request_id,
            decision_id,
            request,
        )
    }

    fn home_pm_target(
        &self,
        project_key: &str,
    ) -> Option<(gwt_core::repo_hash::ProjectKey, Option<String>)> {
        self.tabs.iter().find_map(|tab| {
            let key = self.project_key_for_tab(&tab.id)?;
            (key.as_str() == project_key).then(|| {
                (
                    key.clone(),
                    self.pm_session_for_root(&tab.project_root).cloned(),
                )
            })
        })
    }

    /// Send one Home message to the PM pane of an open project.
    pub(super) fn home_pm_send_events(
        &mut self,
        client_id: ClientId,
        project_key: &str,
        text: &str,
        request_id: u64,
        attachments: Vec<gwt::FileAttachment>,
        (name, from): (Option<String>, Option<gwt::overall_pm::delivery::FromPhone>),
    ) -> Vec<OutboundEvent> {
        if project_key.is_empty() {
            return self.home_overall_send_events(client_id, text, request_id, attachments);
        }
        let Some((key, session_id)) = self.home_pm_target(project_key) else {
            return home_send_refusal(&client_id, request_id, NOT_OPEN);
        };
        let root = self.tabs.iter().find_map(|tab| {
            (self.project_key_for_tab(&tab.id) == Some(&key)).then_some(&tab.project_root)
        });
        let start_waits = root.is_some_and(|root| self.pm_start_waits(root).is_some());
        // On the way to another account the window has its next session already,
        // and the agent of that session is not known yet.
        let window = session_id.as_deref().and_then(|session_id| {
            self.live_pm_window_id(session_id)
                .or_else(|| self.project_window_of_session(&key, session_id))
        });
        let state = root.and_then(|root| self.project_state_for_root(root));
        let words = state.map(|state| std::sync::Arc::clone(&state.pm_words));
        if let Some(words) = &words {
            let begun = lock(words).begin(
                name.as_deref(),
                (client_id.clone(), request_id),
                session_id.as_deref(),
                text,
                gwt_core::timestamp::UtcTimestamp::now(),
            );
            match begun {
                Begun::New => {}
                Begun::There => {
                    self.discard_uploads(&attachments);
                    return vec![home_send_done(&client_id, request_id)];
                }
                Begun::Unsure => {
                    self.discard_uploads(&attachments);
                    return home_send_refusal(&client_id, request_id, UNSURE);
                }
            }
        }
        let events = if session_id.is_none() && !start_waits {
            home_send_refusal(&client_id, request_id, NO_PM)
        } else {
            self.pass_to_pm(
                client_id.clone(),
                (key, session_id, window),
                start_waits,
                text,
                request_id,
                attachments,
                from,
            )
        };
        if let (Some(words), Some(why)) = (words, events.iter().find_map(refusal)) {
            lock(&words).refused(&client_id, request_id, why);
        }
        events
    }

    /// Files that a phone sent for words that do not go to the PM now.
    fn discard_uploads(&self, attachments: &[gwt::FileAttachment]) {
        for attachment in attachments {
            if let gwt::FileAttachment::Uploaded { upload_id, .. } = attachment {
                if let Ok(Some(file)) = self.attachment_uploads.take(upload_id) {
                    let _ = std::fs::remove_file(file.path);
                }
            }
        }
    }

    /// The words of every project's PM, for an outcome that names only who
    /// sent them.
    pub(super) fn with_pm_words(&self, mut act: impl FnMut(&mut PmWords)) {
        for state in self.project_states.values() {
            act(&mut lock(&state.pm_words));
        }
    }

    pub(super) fn pm_words_for_key(&self, key: &str) -> Option<Arc<Mutex<PmWords>>> {
        let tab = self.tabs.iter().find(|tab| {
            self.project_key_for_tab(&tab.id)
                .is_some_and(|project| project.as_str() == key)
        })?;
        let state = self.project_state_for_root(&tab.project_root)?;
        Some(Arc::clone(&state.pm_words))
    }

    #[allow(clippy::too_many_arguments)]
    fn pass_to_pm(
        &mut self,
        client_id: ClientId,
        (key, session_id, window): (ProjectKey, Option<String>, Option<String>),
        start_waits: bool,
        text: &str,
        request_id: u64,
        attachments: Vec<gwt::FileAttachment>,
        from: Option<gwt::overall_pm::delivery::FromPhone>,
    ) -> Vec<OutboundEvent> {
        // What waits already goes first, so that it all comes in its order.
        if self.keeps_words_for(key.as_str())
            || start_waits
            || window.is_some_and(|window| {
                self.window_status(&window) == Some(WindowProcessStatus::Starting)
                    || self.pm_waits_to_resume(&window)
            })
        {
            let root = self.tabs.iter().find_map(|tab| {
                (self.project_key_for_tab(&tab.id) == Some(&key)).then(|| tab.project_root.clone())
            });
            if let Some(root) = root {
                return self.hold_channel_message(
                    client_id,
                    key.to_string(),
                    pm_registry::pm_worktree_path_for_repo_path(&root),
                    request_id,
                    super::overall_pm::Said {
                        text: text.to_owned(),
                        attachments,
                        from,
                    },
                );
            }
        }
        let Some(session_id) = session_id else {
            return home_send_refusal(&client_id, request_id, NO_PM);
        };
        if attachments.is_empty() {
            return self.pane_send_input_for_project_events(
                client_id,
                &key,
                &session_id,
                text,
                Some(request_id),
            );
        }
        let Some(session) = self
            .active_agent_sessions
            .values()
            .find(|session| session.session_id == session_id)
        else {
            return home_send_refusal(&client_id, request_id, NO_PM);
        };
        let Some(runtime) = self.runtimes.get(&session.window_id) else {
            return home_send_refusal(&client_id, request_id, NO_PM);
        };
        let target = gwt::protocol::AttachmentExpectedTarget {
            project_key: key.to_string(),
            session_id,
            host_id: format!(
                "{}:{}",
                runtime.owner_identity.pid, runtime.owner_identity.host_started_at
            ),
            runtime_incarnation: runtime.incarnation,
        };
        let Ok(operation) = self.capture_attachment_operation(
            client_id.clone(),
            session.window_id.clone(),
            Some(format!("home-{request_id}")),
            Some(target),
            attachments.len(),
            None,
        ) else {
            return home_send_refusal(&client_id, request_id, NO_PM);
        };
        let worktree = session.worktree_path.clone();
        let uploads = self.attachment_uploads.clone();
        let proxy = self.proxy.clone();
        let text = text.to_owned();
        let words = self.pm_words_for_key(key.as_str());
        match self.blocking_tasks.try_spawn(move || {
            let staged = stage_home_attachments(&worktree, &uploads, &text, &attachments);
            match staged.and_then(|staged| still_from(from.as_ref(), staged)) {
                Ok(prompt) => proxy.send(UserEvent::HomeAttachmentsReady {
                    operation: Box::new(operation),
                    request_id,
                    prompt,
                }),
                Err(error) => {
                    if let Some(words) = words {
                        lock(&words).refused(&operation.client_id, request_id, &error);
                    }
                    proxy.send(UserEvent::Dispatch(home_send_refusal(
                        &operation.client_id,
                        request_id,
                        &error,
                    )));
                }
            };
        }) {
            Ok(()) => Vec::new(),
            Err(error) => home_send_refusal(&client_id, request_id, &error),
        }
    }

    pub(crate) fn deliver_home_message(
        &mut self,
        operation: super::AttachmentOperation,
        prompt: &str,
        request_id: u64,
    ) -> Vec<OutboundEvent> {
        let target = &operation.expected_target;
        if !self.attachment_operation_is_current(&operation)
            || !self
                .home_pm_target(&target.project_key)
                .is_some_and(|(_, current)| current.as_deref() == Some(target.session_id.as_str()))
        {
            self.with_pm_words(|words| {
                words.refused(&operation.client_id, request_id, PM_CHANGED);
            });
            return home_send_refusal(&operation.client_id, request_id, PM_CHANGED);
        }
        self.with_pm_words(|words| {
            words.written_as(&operation.client_id, request_id, prompt);
        });
        self.pane_send_input_to_window_events(
            operation.client_id,
            &operation.id,
            prompt,
            Some(request_id),
        )
    }
}

fn lock(words: &Mutex<PmWords>) -> std::sync::MutexGuard<'_, PmWords> {
    words.lock().unwrap_or_else(PoisonError::into_inner)
}

fn refusal(event: &OutboundEvent) -> Option<&str> {
    match &event.event {
        BackendEvent::PaneSendResult {
            ok: false, error, ..
        } => Some(error.as_deref().unwrap_or_default()),
        _ => None,
    }
}

/// The PM has these words already.
pub(super) fn home_send_done(client_id: &ClientId, request_id: u64) -> OutboundEvent {
    OutboundEvent::reply(
        client_id,
        BackendEvent::PaneSendResult {
            ok: true,
            window_id: None,
            error: None,
            request_id: Some(request_id),
            message_id: None,
        },
    )
}

pub(super) fn home_send_refusal(
    client_id: &ClientId,
    request_id: u64,
    error: &str,
) -> Vec<OutboundEvent> {
    vec![OutboundEvent::reply(
        client_id,
        BackendEvent::PaneSendResult {
            ok: false,
            window_id: None,
            error: Some(error.to_owned()),
            request_id: Some(request_id),
            message_id: None,
        },
    )]
}

/// A phone's access can end while its files are copied, and then the PM gets
/// nothing of it any more.
fn still_from(
    from: Option<&gwt::overall_pm::delivery::FromPhone>,
    staged: StagedMessage,
) -> Result<String, String> {
    match from {
        Some(phone) if !(phone.still_allowed)() => {
            staged.discard();
            Err("This phone may not send any more.".into())
        }
        _ => Ok(staged.prompt),
    }
}

/// A message whose files are where its agent can read them.
pub(super) struct StagedMessage {
    pub(super) prompt: String,
    files: Vec<PathBuf>,
}

impl StagedMessage {
    pub(super) fn words(prompt: String) -> Self {
        Self {
            prompt,
            files: Vec::new(),
        }
    }

    /// Nobody gets the message, so its files do not stay either.
    pub(super) fn discard(&self) {
        remove_all(&self.files);
    }
}

fn remove_all(files: &[PathBuf]) {
    for file in files {
        let _ = std::fs::remove_file(file);
    }
}

pub(super) fn stage_home_attachments(
    worktree: &Path,
    uploads: &crate::attachment_upload::AttachmentUploadStore,
    text: &str,
    files: &[gwt::FileAttachment],
) -> Result<StagedMessage, String> {
    let (stored, paths): (Vec<_>, Vec<_>) = store_home_attachments(worktree, uploads, files)?
        .into_iter()
        .unzip();
    let files = super::attachments::format_file_attachment_prompt(&paths);
    Ok(StagedMessage {
        prompt: match text.trim_end_matches('\r') {
            "" => format!("{files}\r"),
            text => format!("{text}\n\n{files}\r"),
        },
        files: stored.into_iter().flatten().collect(),
    })
}

/// Save uploaded files below `worktree`. Returns where each one is, and how
/// the agent that works there refers to it.
pub(super) fn store_home_attachments(
    worktree: &Path,
    uploads: &crate::attachment_upload::AttachmentUploadStore,
    files: &[gwt::FileAttachment],
) -> Result<Vec<(Option<PathBuf>, String)>, String> {
    let host = gwt_agent::LaunchRuntimeTarget::Host;
    store_uploaded_files(worktree, host, uploads, files)
}

/// The same for an agent that may work in a container.
pub(super) fn store_uploaded_files(
    worktree: &Path,
    runtime_target: gwt_agent::LaunchRuntimeTarget,
    uploads: &crate::attachment_upload::AttachmentUploadStore,
    files: &[gwt::FileAttachment],
) -> Result<Vec<(Option<PathBuf>, String)>, String> {
    use super::attachments::{prepare_file_attachment, save_file_attachment_with_progress};
    if files.len() > 16 {
        return Err("Choose up to 16 uploaded attachments.".into());
    }
    let tokens = files
        .iter()
        .map(|file| {
            let gwt::FileAttachment::Uploaded { upload_id, .. } = file else {
                return Err("Attachments must be uploaded first.".to_string());
            };
            uuid::Uuid::parse_str(upload_id)
                .map(|id| id.simple().to_string())
                .map_err(|_| "Invalid attachment upload ID.".to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut paths = Vec::with_capacity(files.len());
    for (file, token) in files.iter().zip(tokens) {
        let kept = prepare_file_attachment(
            worktree,
            "",
            runtime_target,
            file,
            &token,
            gwt::protocol::ContentLimits::default(),
            uploads,
        )
        .and_then(|prepared| {
            save_file_attachment_with_progress(&prepared, |_, _| {})?;
            Ok(prepared)
        });
        match kept {
            Ok(prepared) => paths.push((prepared.storage_path, prepared.agent_path)),
            Err(error) => {
                let before: Vec<_> = paths.into_iter().filter_map(|(path, _)| path).collect();
                remove_all(&before);
                return Err(error.to_string());
            }
        }
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phone_whose_access_ended_sends_no_files_to_the_pm() {
        let from = |allowed: bool| gwt::overall_pm::delivery::FromPhone {
            device_id: "phone".into(),
            still_allowed: Box::new(move || allowed),
        };
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let file = temp.path().join("shot.png");
        std::fs::write(&file, b"shot").unwrap();
        let staged = || StagedMessage {
            prompt: "Look".into(),
            files: vec![file.clone()],
        };
        assert!(still_from(Some(&from(true)), staged()).is_ok());
        assert!(still_from(None, staged()).is_ok(), "the computer");
        assert!(file.exists());
        assert!(still_from(Some(&from(false)), staged()).is_err());
        assert!(!file.exists(), "nor do they stay");
    }

    /// The PM works in `pm/runtime`, so what it is told must open from there.
    #[test]
    fn home_attachments_reach_a_pm_that_works_beside_its_worktree() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let worktree = gwt::pm_registry::pm_worktree_path_for_repo_path(&temp.path().join("repo"));
        std::fs::create_dir_all(&worktree).unwrap();
        let runtime = gwt::pm_registry::ensure_pm_runtime_dir_for_pm_worktree(&worktree).unwrap();
        let uploads = crate::attachment_upload::AttachmentUploadStore::new(temp.path().into());
        let (upload_id, path) = uploads.allocate_path();
        std::fs::write(&path, b"PM evidence").unwrap();
        uploads
            .insert(
                upload_id.clone(),
                crate::attachment_upload::UploadedAttachment {
                    path,
                    filename: "evidence.txt".into(),
                    mime_type: None,
                    size: 11,
                },
            )
            .unwrap();
        let file = gwt::FileAttachment::Uploaded {
            upload_id,
            filename: "evidence.txt".into(),
            mime_type: None,
            size: 11,
        };
        let stored = store_home_attachments(&worktree, &uploads, &[file]).unwrap();
        let [(Some(storage_path), agent_path)] = stored.as_slice() else {
            panic!("one stored attachment: {stored:?}");
        };
        assert!(storage_path.starts_with(worktree.join(".gwt/drop-files")));
        assert!(Path::new(agent_path).is_absolute(), "{agent_path}");
        assert_eq!(
            std::fs::read(runtime.join(agent_path)).unwrap(),
            b"PM evidence"
        );
    }

    #[test]
    fn home_attachments_stage_uploaded_bytes_in_the_pm_worktree() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let uploads = crate::attachment_upload::AttachmentUploadStore::new(temp.path().into());
        let (upload_id, path) = uploads.allocate_path();
        std::fs::write(&path, b"PM evidence").unwrap();
        uploads
            .insert(
                upload_id.clone(),
                crate::attachment_upload::UploadedAttachment {
                    path,
                    filename: "evidence.txt".into(),
                    mime_type: None,
                    size: 11,
                },
            )
            .unwrap();
        let file = gwt::FileAttachment::Uploaded {
            upload_id,
            filename: "evidence.txt".into(),
            mime_type: None,
            size: 11,
        };
        let prompt =
            stage_home_attachments(temp.path(), &uploads, "Please review\r", &[file]).unwrap();
        let prompt = prompt.prompt;
        let path = prompt
            .strip_prefix("Please review\n\nFile: ")
            .unwrap()
            .trim_end_matches('\r')
            .trim_matches('"');
        assert_eq!(
            std::fs::read(temp.path().join(path)).unwrap(),
            b"PM evidence"
        );
    }
}
