//! The project of a connected phone: its talk, questions and tasks, and what
//! the person asks from there (Issue #6476, FR-034).
use super::{
    home_conversation::home_send_refusal,
    pm_chat::{decide, DecisionRequest},
    AppRuntime, OutboundEvent, UserEvent,
};
use gwt::{
    mobile_project::{
        answer_to, MobileAsk, MobileAskRequest, MobileDeed, MobileProjectRequest,
        MobileProjectView, MobileRefusal,
    },
    mobile_screen::MobileScreenRequest,
    overall_pm::delivery::FromPhone,
    protocol::{BackendEvent, FrontendEvent},
};
use gwt_core::repo_hash::ProjectKey;

/// An answer to a question on one of this computer's screens on a phone. It is
/// held to what the phone's own page may answer.
fn answer_from_screen(
    proxy: &super::AppEventProxy,
    root: std::path::PathBuf,
    (client_id, id, request_id): (String, String, u64),
    decision: String,
    text: Option<String>,
    still_allowed: impl Fn() -> bool,
) {
    let waiting = gwt::pm_current::load_decisions(&root);
    let items = waiting.as_ref().map(|queue| queue.items.as_slice());
    let (asked, action) = match text {
        Some(_) => (text, "answer"),
        None => (None, "defer"),
    };
    let request = match answer_to(&decision, asked, items.unwrap_or_default()) {
        Ok(MobileDeed::Answer { text, .. }) => DecisionRequest::Answer(text),
        Ok(_) => DecisionRequest::Defer,
        Err(refusal) => {
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                client_id,
                BackendEvent::DecisionResult {
                    id,
                    request_id,
                    decision_id: decision,
                    action: action.to_owned(),
                    ok: false,
                    error: Some(refusal.to_string()),
                    decisions: waiting,
                },
            )]));
            return;
        }
    };
    if still_allowed() {
        decide(
            proxy.clone(),
            root,
            client_id,
            id,
            request_id,
            decision,
            request,
        );
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

impl AppRuntime {
    pub(crate) fn mobile_project_events(
        &mut self,
        request: MobileProjectRequest,
    ) -> Vec<OutboundEvent> {
        match request {
            MobileProjectRequest::View { project, reply } => {
                let tasks = self.project_tasks(&project);
                // A read that cannot start leaves the phone what it has.
                self.read_home_conversation(
                    0,
                    Some(project.clone().as_str()),
                    Default::default(),
                    None,
                    Default::default(),
                    move |event| {
                        let BackendEvent::HomeConversation { projects, .. } = event else {
                            return;
                        };
                        let view = projects
                            .iter()
                            .find_map(|view| MobileProjectView::new(&project, view, &tasks));
                        if let Some(view) = view {
                            let _ = reply.try_send(view);
                        }
                    },
                );
                Vec::new()
            }
            MobileProjectRequest::Resize {
                project,
                window,
                cols,
                rows,
            } => {
                if self.project_key_for_window(&window) != Some(&project) {
                    return Vec::new();
                }
                self.update_terminal_grid_events(&window, cols, rows)
            }
            MobileProjectRequest::ScreenFiles { reply } => {
                // A phone that hears nothing asks again when it is opened.
                let _ = self.blocking_tasks.try_spawn_reading(move || {
                    if let Ok(files) = crate::embedded_web::screen_files() {
                        let _ = reply.try_send(files);
                    }
                });
                Vec::new()
            }
            // The event loop hands it on as a page's own request, on the same
            // turn (`mobile_screen_event`).
            MobileProjectRequest::Screen(_) => Vec::new(),
            MobileProjectRequest::Ask(request) => {
                let MobileAskRequest {
                    access,
                    client_id,
                    id,
                    ask,
                } = *request;
                let authority = self.mobile_host.authorization().clone();
                let project = access.project().clone();
                let phone = access.device_id();
                self.carry_out_ask(&project, client_id, id, (phone, ask), move || {
                    access.is_open(&authority, now())
                })
            }
        }
    }

    /// What a page of this computer's screens asked from a phone, as the
    /// request of a page of that project. `None` once the access ended.
    pub(crate) fn mobile_screen_event(&self, request: MobileScreenRequest) -> Option<UserEvent> {
        let MobileScreenRequest {
            access,
            client_id,
            event,
        } = request;
        let authority = self.mobile_host.authorization().clone();
        if !access.is_open(&authority, now()) {
            return None;
        }
        let still_allowed = {
            let access = access.clone();
            move || access.is_open(&authority, now())
        };
        self.carry_out_screen(access.project(), client_id, event, still_allowed)
    }

    pub(super) fn carry_out_screen(
        &self,
        project: &ProjectKey,
        client_id: String,
        event: FrontendEvent,
        still_allowed: impl Fn() -> bool + Send + 'static,
    ) -> Option<UserEvent> {
        // A page of the computer opens its project when it connects. A phone
        // opens none, and a closed one stays closed.
        let root = self.mobile_project_root(project)?;
        let (id, request_id, decision, text) = match event {
            FrontendEvent::AnswerDecision {
                id,
                request_id,
                decision_id,
                answer,
            } => (id, request_id, decision_id, Some(answer)),
            FrontendEvent::DeferDecision {
                id,
                request_id,
                decision_id,
            } => (id, request_id, decision_id, None),
            event => {
                return Some(UserEvent::Frontend {
                    client_id,
                    client_scope: Some(super::ClientScope::Project(project.clone())),
                    event,
                    received_at: std::time::Instant::now(),
                })
            }
        };
        let proxy = self.proxy.clone();
        // Without a free worker nothing is done, and the page says that no
        // answer came.
        let _ = self.blocking_tasks.try_spawn(move || {
            answer_from_screen(
                &proxy,
                root,
                (client_id, id, request_id),
                decision,
                text,
                still_allowed,
            );
        });
        None
    }

    /// Do what the person asked, unless their access ended: then the session
    /// itself ends as well, and nobody waits for an outcome.
    pub(super) fn carry_out_ask(
        &mut self,
        project: &ProjectKey,
        client_id: String,
        id: u64,
        (phone, ask): (String, MobileAsk),
        still_allowed: impl Fn() -> bool + Send + 'static,
    ) -> Vec<OutboundEvent> {
        if !still_allowed() {
            return Vec::new();
        }
        if matches!(ask, MobileAsk::Tell { .. }) {
            return match ask.admit(&[]) {
                Ok(MobileDeed::Tell(text)) => self.home_pm_send_events(
                    client_id,
                    project.as_str(),
                    &format!("{text}\r"),
                    id,
                    Vec::new(),
                    Some(FromPhone {
                        device_id: phone,
                        still_allowed: Box::new(still_allowed),
                    }),
                ),
                Ok(_) => Vec::new(),
                Err(refusal) => home_send_refusal(&client_id, id, &refusal.to_string()),
            };
        }
        let Some(root) = self.mobile_project_root(project) else {
            return home_send_refusal(&client_id, id, "This project is not open on your computer.");
        };
        let proxy = self.proxy.clone();
        let (reply_client, project) = (client_id.clone(), project.to_string());
        let started = self.blocking_tasks.try_spawn(move || {
            let waiting = gwt::pm_current::load_decisions(&root).map(|queue| queue.items);
            let (question, decision) = match ask.admit(waiting.as_deref().unwrap_or_default()) {
                Ok(MobileDeed::Answer { question, text }) => {
                    (question, DecisionRequest::Answer(text))
                }
                Ok(MobileDeed::Later { question }) => (question, DecisionRequest::Defer),
                Ok(MobileDeed::Tell(_)) => return,
                Err(refusal) => {
                    let reason = match (refusal, waiting) {
                        (MobileRefusal::Gone, None) => {
                            "Your computer could not read its questions.".to_owned()
                        }
                        (refusal, _) => refusal.to_string(),
                    };
                    let refused = home_send_refusal(&reply_client, id, &reason);
                    proxy.send(UserEvent::Dispatch(refused));
                    return;
                }
            };
            if still_allowed() {
                decide(proxy, root, reply_client, project, id, question, decision);
            }
        });
        match started {
            Ok(()) => Vec::new(),
            Err(error) => home_send_refusal(&client_id, id, &error),
        }
    }

    fn mobile_project_root(&self, project: &ProjectKey) -> Option<std::path::PathBuf> {
        self.tabs
            .iter()
            .find(|tab| self.project_key_for_tab(&tab.id) == Some(project))
            .map(|tab| tab.project_root.clone())
    }
}
