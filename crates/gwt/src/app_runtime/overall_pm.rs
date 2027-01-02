//! The overall PM in the running app (#8152): keep it running while its switch
//! is on, and hand every PM what waits for it.
//!
//! It is the PM of a repository gwt keeps for it, opened like a project and
//! left out of what the person sees as projects.

use std::{
    sync::PoisonError,
    time::{Duration, Instant},
};

use gwt::overall_pm::{
    self,
    delivery::{self, Delivery, Due},
    home::{self, PmState},
};

use gwt_core::timestamp::UtcTimestamp;

use super::{
    home_conversation::{
        home_send_refusal, stage_home_attachments, store_home_attachments, StagedMessage,
    },
    *,
};
use crate::app_runtime::pm::PmEnsureTrigger;

/// Pane input request ids of deliveries, kept clear of the clients' own ids
/// and of the decision answers'.
const DELIVERY_REQUEST_BASE: u64 = 1 << 61;
/// A pane that never confirms a write does not hold its PM's queue for good.
const DELIVERY_ACK_WINDOW: Duration = Duration::from_secs(60);
/// How long to leave a start alone that did not get the overall PM running.
const START_PAUSE: Duration = Duration::from_secs(60);
/// How long the owner's words wait for a PM in the middle of a turn before
/// they are typed in anyway. Every supported tool then takes them up itself.
pub(super) const OWNER_WAIT: Duration = Duration::from_secs(120);
/// How often to ask whether the overall PM has to leave a contract with little
/// left.
const LIMIT_CHECK_PAUSE: Duration = Duration::from_secs(30);

const OVERALL_PM_OFF: &str = "The overall Project Manager is off on this computer.";

/// What one look at the machine's files found.
#[derive(Debug, Clone)]
pub(crate) struct OverallPmObservation {
    enabled: bool,
    due: Due,
}

/// A worker took a delivery out of the queue, so that nothing else hands it
/// out or takes it back while it is typed in.
#[derive(Debug, Clone)]
pub(crate) struct ClaimedPmDelivery {
    to: String,
    window_id: String,
    delivery: Option<Delivery>,
}

#[derive(Debug)]
struct HandingOut {
    started: Instant,
    /// The pane input that carries it, once it was sent.
    input: Option<(u64, Delivery)>,
}

#[derive(Debug, Default)]
pub(crate) struct OverallPmRuntime {
    /// The switch as last seen. Nothing is known before the first look.
    enabled: Option<bool>,
    /// The one delivery each PM is being handed, by project key.
    handing_out: HashMap<String, HandingOut>,
    /// The projects whose PM has words of the owner still waiting for it.
    keeping: HashSet<String>,
    /// When a delivery was first seen waiting for a busy PM.
    waiting_since: HashMap<String, Instant>,
    sequence: u64,
    /// When its place was last asked to open.
    home_asked: Option<Instant>,
    /// When the overall PM was last asked to start.
    start_asked: Option<Instant>,
    /// It was switched on, and nothing has asked it to start since.
    first_start: bool,
    /// When it was last asked whether the overall PM has to move.
    limit_checked: Option<Instant>,
}

/// Read the switch and the deliveries and hand them to the event loop. Runs on
/// a worker.
pub(super) fn send_observation(proxy: &AppEventProxy) {
    let observed = overall_pm::load().and_then(|state| {
        let now = UtcTimestamp::now();
        Ok(OverallPmObservation {
            enabled: state.enabled,
            due: if state.enabled {
                delivery::due(now)?
            } else {
                delivery::due_in_channels(now)?
            },
        })
    });
    match observed {
        Ok(observed) => proxy.send(UserEvent::OverallPmObserved(observed)),
        Err(error) => tracing::warn!(%error, "the overall PM's files could not be read"),
    }
}

/// What the owner said to a project's PM, and the phone it came from.
pub(super) struct Said {
    pub(super) text: String,
    pub(super) attachments: Vec<gwt::FileAttachment>,
    pub(super) from: Option<delivery::FromPhone>,
}

impl ProjectTabRuntime {
    /// Whether this is the overall PM's own place and not a project.
    pub(crate) fn is_overall_pm_home(&self) -> bool {
        overall_pm::is_home(&self.project_root)
    }
}

impl AppRuntime {
    /// The projects the person opened.
    pub(crate) fn listed_tabs(&self) -> impl Iterator<Item = &ProjectTabRuntime> {
        self.tabs.iter().filter(|tab| !tab.is_overall_pm_home())
    }

    /// A PM that ended its turn is free for what waits for it, and may have
    /// left something for another one. This word comes only when the turn
    /// really ended: a pane that rests can still be sent on by a Stop check.
    pub(super) fn observe_pm_turn_end(
        &self,
        context: &ProjectContext,
        event: &gwt::RuntimeHookEvent,
    ) {
        if event.kind == gwt::RuntimeHookEventKind::CoordinationEvent
            && event.source_event.as_deref() == Some("Stop")
            && event.gwt_session_id.is_some()
            && self.pm_session_for_root(&context.project_root) == event.gwt_session_id.as_ref()
        {
            self.scan_overall_pm();
        }
    }

    /// Look for a changed switch and for deliveries. Runs on the convergence
    /// tick and when a PM finished a turn. A machine that never used the
    /// overall PM stops at the first check.
    pub(crate) fn scan_overall_pm(&self) {
        if !overall_pm::directory().exists() {
            return;
        }
        let proxy = self.proxy.clone();
        // On a new machine the PM waits for the person to start it.
        let may_wait = self.overall_pm_tab().is_none() && !self.knows_a_project();
        let _ = self.blocking_tasks.try_spawn(move || {
            if may_wait
                && overall_pm::enabled()
                // A ledger that cannot be read is no sign of a start.
                && gwt::first_run_setup::waits_for_start().unwrap_or(true)
            {
                return;
            }
            send_observation(&proxy);
        });
    }

    pub(crate) fn overall_pm_observed(
        &mut self,
        observed: OverallPmObservation,
    ) -> Vec<OutboundEvent> {
        let switched_on = observed.enabled && self.overall_pm.enabled != Some(true);
        self.overall_pm.enabled = Some(observed.enabled);
        let mut events;
        if observed.enabled {
            events = self.keep_overall_pm_running(switched_on);
            events.extend(self.move_overall_pm_off_its_limit());
        } else {
            events = self.stop_overall_pm();
        }
        self.release_unseen(observed.due.unseen);
        self.hand_out_deliveries(observed.due.waiting);
        events
    }

    fn overall_pm_tab(&self) -> Option<&ProjectTabRuntime> {
        self.tabs.iter().find(|tab| tab.is_overall_pm_home())
    }

    /// As if `by` had gone by since its last start.
    #[cfg(test)]
    pub(super) fn let_overall_pm_time_pass(&mut self, by: Duration) {
        let asked = &mut self.overall_pm.start_asked;
        *asked = asked.and_then(|at| at.checked_sub(by));
    }

    pub(super) fn keep_overall_pm_running(&mut self, switched_on: bool) -> Vec<OutboundEvent> {
        self.overall_pm.first_start |= switched_on;
        let paused = |at: Option<Instant>| at.is_some_and(|at| at.elapsed() < START_PAUSE);
        let Some(tab) = self.overall_pm_tab() else {
            // The person's own navigation goes first; the next look tries
            // again.
            if self.pending_project_navigation.is_some()
                || (paused(self.overall_pm.home_asked) && !switched_on)
            {
                return Vec::new();
            }
            self.overall_pm.home_asked = Some(Instant::now());
            return self.request_overall_pm_home();
        };
        if paused(self.overall_pm.start_asked) && !self.overall_pm.first_start {
            return Vec::new();
        }
        let (tab_id, root) = (tab.id.clone(), tab.project_root.clone());
        let running = self
            .pm_session_for_root(&root)
            .is_some_and(|session| self.live_pm_window_id(session).is_some());
        let starting = self
            .project_state_for_root(&root)
            .is_some_and(|state| !state.pending_pm_launches.is_empty());
        let first_start = std::mem::take(&mut self.overall_pm.first_start);
        // It starts with the answer it waits for, or with the next look at a
        // place that is still taken.
        let waits = self.pms_without_an_answer.tabs.contains(&tab_id)
            || !first_start
                && self
                    .project_state_for_root(&root)
                    .is_some_and(|state| state.pm_place_looks.is_waiting(Instant::now()));
        if running || starting || waits {
            return Vec::new();
        }
        self.overall_pm.start_asked = Some(Instant::now());
        self.ensure_pm_agent_for_tab(
            &tab_id,
            // Later starts respect the pause after a crash.
            if first_start {
                PmEnsureTrigger::Explicit
            } else {
                PmEnsureTrigger::Automatic
            },
        )
    }

    /// Between two replies, take the overall PM to another contract or tool
    /// before its limit stops it, or because it did (FR-033). A project's PM
    /// does so with its own rounds, which the overall PM has none of.
    fn move_overall_pm_off_its_limit(&mut self) -> Vec<OutboundEvent> {
        let checked = self.overall_pm.limit_checked;
        if checked.is_some_and(|at| at.elapsed() < LIMIT_CHECK_PAUSE) {
            return Vec::new();
        }
        let Some(tab) = self.overall_pm_tab() else {
            return Vec::new();
        };
        let root = tab.project_root.clone();
        let Some(key) = self.project_key_for_tab(&tab.id) else {
            return Vec::new();
        };
        let between_replies = !self.overall_pm.handing_out.contains_key(key.as_str())
            && self.pm_window_for_key(key.as_str()).is_some_and(|window| {
                self.pm_takes_input(&window, false)
                    || (self.window_quota_wait(&window).is_some()
                        && !self.person_is_typing(&window))
            });
        if !between_replies {
            return Vec::new();
        }
        self.overall_pm.limit_checked = Some(Instant::now());
        self.move_pm_off_its_limit(&root).unwrap_or_default()
    }

    /// Stop the overall PM only. Its registration and conversation stay, so
    /// turning it on again continues where it was (FR-031).
    fn stop_overall_pm(&mut self) -> Vec<OutboundEvent> {
        let window = self
            .overall_pm_tab()
            .and_then(|tab| self.pm_session_for_root(&tab.project_root))
            .and_then(|session| self.live_pm_window_id(session));
        window.map_or_else(Vec::new, |window| self.close_window_events(&window))
    }

    /// A PM that is free and never began on what it was handed did not get it.
    fn release_unseen(&self, unseen: Vec<Delivery>) {
        for delivery in unseen {
            let free = self.pm_window_for_key(&delivery.to).is_some_and(|window| {
                self.window_status(&window) == Some(WindowProcessStatus::Idle)
            });
            if free && !self.overall_pm.handing_out.contains_key(&delivery.to) {
                self.put_back(delivery.id, true);
            }
        }
    }

    /// The next look hands it out again.
    fn put_back(&self, id: String, typed_in: bool) {
        let _ = self.blocking_tasks.try_spawn(move || {
            if let Err(error) = delivery::release(&id, typed_in) {
                tracing::warn!(%error, "a PM delivery could not be put back");
            }
        });
    }

    /// Hand out at most one delivery per PM: the next one goes when that PM is
    /// free again (FR-027). A worker claims it first; the text is typed in when
    /// the claim is back.
    fn hand_out_deliveries(&mut self, waiting: Vec<Delivery>) {
        let state = &mut self.overall_pm;
        state
            .handing_out
            .retain(|_, handing| handing.started.elapsed() < DELIVERY_ACK_WINDOW);
        state
            .waiting_since
            .retain(|id, _| waiting.iter().any(|delivery| delivery.id == *id));
        let handing_out = &state.handing_out;
        state.keeping.retain(|key| {
            handing_out.contains_key(key) || waiting.iter().any(|delivery| delivery.to == *key)
        });
        // What was kept before gwt started again goes first as well.
        let owner = waiting.iter().filter(|delivery| delivery.is_from_owner());
        state
            .keeping
            .extend(owner.map(|delivery| delivery.to.clone()));
        let mut served: HashSet<String> = state.handing_out.keys().cloned().collect();
        for delivery in waiting {
            if !served.insert(delivery.to.clone()) {
                continue;
            }
            let Some((window_id, session)) = self.pm_window_and_session(&delivery.to) else {
                continue;
            };
            let since = *self
                .overall_pm
                .waiting_since
                .entry(delivery.id.clone())
                .or_insert_with(Instant::now);
            let overdue = delivery.is_from_owner() && since.elapsed() >= OWNER_WAIT;
            if !self.pm_takes_input(&window_id, overdue) {
                continue;
            }
            let proxy = self.proxy.clone();
            let to = delivery.to.clone();
            let claimed = self.blocking_tasks.try_spawn(move || {
                let claimed = delivery::claim(&delivery.id, &session).unwrap_or_else(|error| {
                    tracing::warn!(%error, "a PM delivery could not be claimed");
                    None
                });
                proxy.send(UserEvent::PmDeliveryClaimed(Box::new(ClaimedPmDelivery {
                    to: delivery.to,
                    window_id,
                    delivery: claimed,
                })));
            });
            if claimed.is_ok() {
                self.overall_pm.handing_out.insert(
                    to,
                    HandingOut {
                        started: Instant::now(),
                        input: None,
                    },
                );
            }
        }
    }

    pub(crate) fn pm_delivery_claimed(&mut self, claimed: ClaimedPmDelivery) -> Vec<OutboundEvent> {
        let Some(delivery) = claimed.delivery else {
            self.overall_pm.handing_out.remove(&claimed.to);
            return Vec::new();
        };
        // The PM may have started something else, or a person started typing.
        let busy = matches!(
            self.window_status(&claimed.window_id),
            Some(WindowProcessStatus::Running | WindowProcessStatus::Starting)
        );
        if !self.pm_takes_input(&claimed.window_id, busy && delivery.is_from_owner()) {
            self.overall_pm.handing_out.remove(&claimed.to);
            self.put_back(delivery.id, false);
            return Vec::new();
        }
        self.send_delivery(&claimed.window_id, delivery)
    }

    fn pm_window_for_key(&self, key: &str) -> Option<String> {
        self.pm_window_and_session(key).map(|(window, _)| window)
    }

    fn pm_window_and_session(&self, key: &str) -> Option<(String, String)> {
        let tab = self.tabs.iter().find(|tab| {
            self.project_key_for_tab(&tab.id)
                .is_some_and(|project| project.as_str() == key)
        })?;
        let session = self.pm_session_for_root(&tab.project_root)?;
        let session_id = session.to_string();
        Some((self.live_pm_window_id(session)?, session_id))
    }

    /// A PM at a permission question must never get text: it could answer the
    /// question. Text the person is typing is left alone too.
    fn pm_takes_input(&self, window_id: &str, overdue: bool) -> bool {
        if self.keyboard_is_taken(window_id) {
            return false;
        }
        match self.window_status(window_id) {
            Some(WindowProcessStatus::Idle) => true,
            // A tool that never says that it has started takes them in the end.
            Some(WindowProcessStatus::Running | WindowProcessStatus::Starting) => overdue,
            _ => false,
        }
    }

    pub(super) fn keeps_words_for(&self, key: &str) -> bool {
        self.overall_pm.keeping.contains(key)
    }

    /// Whether what gwt types into a window would not reach its agent as a
    /// message: it asks a question, or a person is typing. An agent without
    /// hooks stays `Starting` while it works, so that state says nothing here.
    pub(super) fn keyboard_is_taken(&self, window_id: &str) -> bool {
        self.person_is_typing(window_id)
            || self.window_status(window_id) == Some(WindowProcessStatus::Waiting)
            || self.runtimes.get(window_id).is_none_or(|runtime| {
                gwt::window_state::choice_is_open(
                    self.approval_prompt_provider(window_id),
                    &runtime.screen,
                )
            })
    }

    pub(super) fn person_is_typing(&self, window_id: &str) -> bool {
        self.runtimes.get(window_id).is_some_and(|runtime| {
            runtime
                .has_unsent_user_input
                .load(std::sync::atomic::Ordering::Acquire)
        })
    }

    fn send_delivery(&mut self, window_id: &str, delivery: Delivery) -> Vec<OutboundEvent> {
        let text = delivery.prompt();
        let runtime = self.runtimes.get(window_id);
        let (Ok(text), Some(runtime)) = (text, runtime) else {
            self.overall_pm.handing_out.remove(&delivery.to);
            self.put_back(delivery.id, false);
            return Vec::new();
        };
        let command = gwt::project_runtime::events::OwnerCommand::SendInput {
            id: runtime.owner_pane_id.clone(),
            incarnation: runtime.incarnation,
            text,
        };
        self.overall_pm.sequence += 1;
        let request_id = DELIVERY_REQUEST_BASE + self.overall_pm.sequence;
        self.overall_pm.handing_out.insert(
            delivery.to.clone(),
            HandingOut {
                started: Instant::now(),
                input: Some((request_id, delivery)),
            },
        );
        self.queue_remote_runtime_command(
            window_id,
            command,
            RemoteRuntimeCommandKind::Input {
                reply_client: None,
                request_id: Some(request_id),
            },
        )
    }

    /// The pane owner answered one delivery. What it did not take waits again.
    pub(super) fn settle_pm_delivery(&mut self, request_id: u64, written: bool) {
        let is_it = |handing: &HandingOut| {
            let input = handing.input.as_ref();
            input.is_some_and(|(input, _)| *input == request_id)
        };
        let handing_out = &mut self.overall_pm.handing_out;
        let Some(to) = handing_out
            .iter()
            .find_map(|(to, handing)| is_it(handing).then(|| to.clone()))
        else {
            return;
        };
        let Some((_, delivery)) = handing_out.remove(&to).and_then(|handing| handing.input) else {
            return;
        };
        if !written {
            return self.put_back(delivery.id, false);
        }
        if let (delivery::Content::Channel { text, .. }, Some(session)) =
            (&delivery.content, &delivery.session)
        {
            if let Some(said) = self.pm_words_for_key(&to) {
                said.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .handed_out(&delivery.id, session, text, UtcTimestamp::now());
            }
        }
        let id = delivery.id;
        let _ = self.blocking_tasks.try_spawn(move || {
            if let Err(error) = delivery::written(&id) {
                tracing::warn!(%error, "a PM delivery could not be recorded");
            }
        });
    }

    /// The quota wait of one PM window, as its execution owner reports it.
    pub(super) fn window_quota_wait(&self, window: &str) -> Option<gwt::pm_limit::PmLimit> {
        if self.window_status(window) != Some(WindowProcessStatus::Waiting) {
            return None;
        }
        gwt::pm_limit::from_status_detail(self.window_details.get(window)?)
    }

    /// What the overall PM is doing and its window, or nothing while it is off.
    pub(super) fn overall_pm_now(&self) -> Option<(PmState, Option<String>)> {
        if self.overall_pm.enabled != Some(true) {
            return None;
        }
        let window = self
            .overall_pm_tab()
            .and_then(|tab| self.pm_session_for_root(&tab.project_root))
            .and_then(|session| self.live_pm_window_id(session));
        let starting = self.overall_pm_tab().is_none_or(|tab| {
            self.project_state_for_root(&tab.project_root)
                .is_some_and(|state| !state.pending_pm_launches.is_empty())
        });
        let state = match window.as_deref().and_then(|id| self.window_status(id)) {
            Some(WindowProcessStatus::Starting) => PmState::Starting,
            Some(
                WindowProcessStatus::Running
                | WindowProcessStatus::Idle
                | WindowProcessStatus::Waiting,
            ) => PmState::Running,
            _ if starting => PmState::Starting,
            _ => PmState::Stopped,
        };
        Some((state, window))
    }

    /// What the Home reply needs from the event loop, or nothing while the
    /// overall PM is off.
    pub(super) fn overall_home_request(&self, before: Option<String>) -> Option<HomeRequest> {
        let (pm_state, window) = self.overall_pm_now()?;
        let status = window.as_deref().and_then(|id| self.window_status(id));
        let root = self.overall_pm_tab().map(|tab| tab.project_root.clone());
        let pm_limit = match (&window, &root) {
            (Some(window), _) => self.window_quota_wait(window),
            (None, Some(root)) => self.pm_start_waits(root),
            (None, None) => None,
        };
        let pm_hold = match &root {
            Some(root) if pm_limit.is_none() => self.pm_hold(root, window.as_deref()),
            _ => None,
        };
        Some(HomeRequest {
            projects: self
                .listed_tabs()
                .filter_map(|tab| {
                    Some(home::Project {
                        key: self.project_key_for_tab(&tab.id)?.to_string(),
                        name: tab.title.clone(),
                        root: tab.project_root.clone(),
                        pm_running: self
                            .pm_session_for_root(&tab.project_root)
                            .is_some_and(|session| self.live_pm_window_id(session).is_some()),
                    })
                })
                .collect(),
            pm_state,
            pm_limit,
            pm_hold,
            root,
            replying: status == Some(WindowProcessStatus::Running),
            before,
        })
    }

    /// Keep what the owner said in a project's channel while its PM waits for
    /// its quota. It is typed in, in order, when the PM is back.
    pub(super) fn hold_channel_message(
        &mut self,
        client_id: ClientId,
        key: String,
        worktree: PathBuf,
        request_id: u64,
        said: Said,
    ) -> Vec<OutboundEvent> {
        let Said {
            text,
            attachments,
            from,
        } = said;
        self.overall_pm.keeping.insert(key.clone());
        let uploads = self.attachment_uploads.clone();
        let proxy = self.proxy.clone();
        let reply_to = client_id.clone();
        let said = self.pm_words_for_key(&key);
        let spawned = self.blocking_tasks.try_spawn(move || {
            let words = if attachments.is_empty() {
                Ok(StagedMessage::words(text))
            } else {
                stage_home_attachments(&worktree, &uploads, &text, &attachments)
            };
            let held = words.and_then(|staged| {
                delivery::hold(&key, &staged.prompt, from.as_ref()).map_err(|error| {
                    staged.discard();
                    error.to_string()
                })
            });
            if let Some(said) = said {
                let mut said = said.lock().unwrap_or_else(PoisonError::into_inner);
                match &held {
                    Ok(held) => said.held(&reply_to, request_id, &held.id),
                    Err(error) => said.refused(&reply_to, request_id, error),
                }
            }
            proxy.send(UserEvent::Dispatch(match held {
                Ok(held) => vec![OutboundEvent::reply(
                    &reply_to,
                    BackendEvent::PaneSendResult {
                        ok: true,
                        window_id: None,
                        error: None,
                        request_id: Some(request_id),
                        message_id: Some(held.id),
                    },
                )],
                Err(error) => home_send_refusal(&reply_to, request_id, &error),
            }));
            send_observation(&proxy);
        });
        match spawned {
            Ok(()) => Vec::new(),
            Err(error) => home_send_refusal(&client_id, request_id, &error),
        }
    }

    /// Start it again on the person's word: at once, whatever pause a failed
    /// start left (FR-062).
    pub(super) fn start_overall_pm_events(
        &mut self,
        client_id: ClientId,
        request_id: u64,
        new_conversation: bool,
    ) -> Vec<OutboundEvent> {
        let mut events = Vec::new();
        let mut error = None;
        let context = self
            .overall_pm_tab()
            .map(|tab| tab.id.clone())
            .and_then(|tab| self.project_context(&tab));
        if !self.overall_pm_is_on() {
            error = Some(OVERALL_PM_OFF.to_string());
        } else if let Some(context) = context {
            self.overall_pm.start_asked = Some(Instant::now());
            match self.restart_pm(&context, new_conversation) {
                Ok(started) => events = started,
                Err(reason) => error = Some(reason),
            }
        } else {
            events = self.keep_overall_pm_running(true);
        }
        events.push(OutboundEvent::reply(
            client_id,
            BackendEvent::OverallPmStart { request_id, error },
        ));
        events
    }

    pub(super) fn overall_pm_is_on(&self) -> bool {
        self.overall_pm.enabled == Some(true)
    }

    /// Record what the owner said to the overall PM, then hand it out. The
    /// reply means that it is safe, not that the PM already has it (FR-021).
    pub(super) fn home_overall_send_events(
        &mut self,
        client_id: ClientId,
        text: &str,
        request_id: u64,
        attachments: Vec<gwt::FileAttachment>,
    ) -> Vec<OutboundEvent> {
        if self.overall_pm.enabled != Some(true) {
            return home_send_refusal(&client_id, request_id, OVERALL_PM_OFF);
        }
        let worktree = self
            .overall_pm_tab()
            .map(|tab| gwt::pm_registry::pm_worktree_path_for_repo_path(&tab.project_root));
        let uploads = self.attachment_uploads.clone();
        let proxy = self.proxy.clone();
        let text = text.to_owned();
        let reply_to = client_id.clone();
        let spawned = self.blocking_tasks.try_spawn(move || {
            let recorded = overall_attachments(worktree.as_deref(), &uploads, &attachments)
                .and_then(|files| {
                    overall_pm::conversation::say(&text, files).map_err(|error| error.to_string())
                });
            proxy.send(UserEvent::Dispatch(match recorded {
                Ok(message) => vec![OutboundEvent::reply(
                    &reply_to,
                    BackendEvent::PaneSendResult {
                        ok: true,
                        window_id: None,
                        error: None,
                        request_id: Some(request_id),
                        message_id: Some(message.id),
                    },
                )],
                Err(error) => home_send_refusal(&reply_to, request_id, &error),
            }));
            send_observation(&proxy);
        });
        match spawned {
            Ok(()) => Vec::new(),
            Err(error) => home_send_refusal(&client_id, request_id, &error),
        }
    }

    /// Move a message to other projects (`Some`), or take it back (`None`).
    pub(super) fn home_message_events(
        &self,
        client_id: ClientId,
        message_id: String,
        projects: Option<Vec<String>>,
        request_id: u64,
    ) -> Vec<OutboundEvent> {
        let open = |key: &String| {
            self.listed_tabs().any(|tab| {
                self.project_key_for_tab(&tab.id)
                    .is_some_and(|project| project.as_str() == key)
            })
        };
        let result =
            move |message_id: String, error: Option<String>| BackendEvent::HomeMessageResult {
                request_id,
                message_id,
                ok: error.is_none(),
                error,
            };
        // What waits in a project's own channel does not need the overall PM.
        let overall = self.overall_pm.enabled == Some(true);
        let refusal = if !overall && projects.is_some() {
            Some(OVERALL_PM_OFF.to_owned())
        } else if projects.iter().flatten().any(|key| !open(key)) {
            Some("This project is not open. Open it from Projects, then try again.".to_owned())
        } else {
            None
        };
        if refusal.is_some() {
            return vec![OutboundEvent::reply(
                &client_id,
                result(message_id, refusal),
            )];
        }
        if projects.is_none() {
            let mut known = false;
            self.with_pm_words(|words| known |= words.forget(&message_id));
            if known {
                return vec![OutboundEvent::reply(&client_id, result(message_id, None))];
            }
        }
        let proxy = self.proxy.clone();
        let (reply_to, id) = (client_id.clone(), message_id.clone());
        let spawned = self.blocking_tasks.try_spawn(move || {
            let changed = match projects {
                Some(projects) => overall_pm::conversation::move_message(&id, projects),
                None if overall => overall_pm::conversation::cancel(&id),
                None => overall_pm::conversation::cancel_held(&id),
            };
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                &reply_to,
                result(id, changed.err().map(|error| error.to_string())),
            )]));
            send_observation(&proxy);
        });
        match spawned {
            Ok(()) => Vec::new(),
            Err(error) => vec![OutboundEvent::reply(
                &client_id,
                result(message_id, Some(error)),
            )],
        }
    }
}

/// What a worker reads for the overall PM's chat on Home.
pub(super) struct HomeRequest {
    projects: Vec<home::Project>,
    pm_state: PmState,
    pm_limit: Option<gwt::pm_limit::PmLimit>,
    pm_hold: Option<gwt::pm_hold::PmHold>,
    /// Where it runs, once it has its place.
    root: Option<PathBuf>,
    replying: bool,
    before: Option<String>,
}

impl HomeRequest {
    pub(super) fn read(
        self,
        projects: &mut [gwt::HomeProjectConversationView],
    ) -> home::HomeOverallView {
        let mut view = home::read(
            &self.projects,
            self.pm_state,
            self.replying,
            self.before.as_deref(),
        );
        view.pm_limit = self.pm_limit;
        view.pm_hold = self.pm_hold;
        if let (Some(hold), Some(root)) = (&mut view.pm_hold, &self.root) {
            let prefs = gwt::pm_registry::load_pm_prefs(
                &gwt::pm_registry::pm_prefs_path_for_repo_path(root),
            );
            hold.explain(prefs.ok().and_then(|prefs| prefs.start_block));
        }
        for project in projects {
            if let Some(page) = &mut project.conversation {
                view.tie_to_channel(&project.project_key, page);
            }
        }
        view
    }
}

/// The words that wait for these projects' PMs. A machine that never held any
/// reads nothing.
pub(super) fn read_held(projects: &mut [gwt::HomeProjectConversationView]) {
    if !overall_pm::directory().exists() {
        return;
    }
    match delivery::held() {
        Ok(mut held) => {
            for project in projects {
                project.held = held.remove(&project.project_key).unwrap_or_default();
            }
        }
        Err(error) => {
            tracing::warn!(%error, "the messages that wait for a PM could not be read");
        }
    }
}

/// Keep the files where the overall PM works and name them by full path, since
/// other PMs get the same message.
fn overall_attachments(
    worktree: Option<&Path>,
    uploads: &crate::attachment_upload::AttachmentUploadStore,
    files: &[gwt::FileAttachment],
) -> Result<Option<(String, Vec<String>)>, String> {
    if files.is_empty() {
        return Ok(None);
    }
    let worktree = worktree
        .filter(|worktree| worktree.exists())
        .ok_or("The overall Project Manager is still starting. Try again in a moment.")?;
    let paths: Vec<String> = store_home_attachments(worktree, uploads, files)?
        .into_iter()
        .map(|(path, name)| path.map_or(name, |path| path.display().to_string()))
        .collect();
    let names = files
        .iter()
        .filter_map(|file| match file {
            gwt::FileAttachment::Uploaded { filename, .. } => Some(filename.clone()),
            _ => None,
        })
        .collect();
    let line = super::attachments::format_file_attachment_prompt(&paths);
    Ok(Some((line, names)))
}

#[cfg(test)]
impl AppRuntime {
    pub(super) fn forget_overall_pm_limit_check(&mut self) {
        self.overall_pm.limit_checked = None;
    }

    pub(super) fn overall_pm_in_flight_is_empty(&self) -> bool {
        self.overall_pm.handing_out.is_empty()
    }
}
