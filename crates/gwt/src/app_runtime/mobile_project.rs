//! The project of a connected phone: its talk, questions and tasks, and what
//! the person asks from there (Issue #6476, FR-034).
use super::{
    home_conversation::home_send_refusal,
    pm_chat::{decide, DecisionRequest},
    AppRuntime, OutboundEvent, UserEvent,
};
use gwt::{
    mobile_host::{
        consent,
        person::{Offer, PersonCheck},
    },
    mobile_presence::Passkey,
    mobile_project::{
        answer_to, look, MobileAsk, MobileAskRequest, MobileDeed, MobilePersonAsk,
        MobilePersonRequest, MobileProjectRequest, MobileProjectView, MobileRefusal, MobileTold,
        PersonAnswer,
    },
    mobile_screen::{MobileScreenRequest, ScreenUpload, UploadStep},
    overall_pm::delivery::FromPhone,
    protocol::{BackendEvent, FrontendEvent},
};
use gwt_core::repo_hash::ProjectKey;
use std::time::Instant;
use tokio::sync::mpsc::Sender;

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

/// How long the window about a passkey waits for the person.
const PASSKEY_WINDOW: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// Which phone asks for a step, and in which project.
pub(super) struct Asker {
    pub project: ProjectKey,
    pub device: String,
    pub client_id: String,
    pub id: u64,
}

/// Do one step to an answer that only the phone's person may give there.
pub(super) fn person_step(
    proxy: &super::AppEventProxy,
    person: &PersonCheck,
    root: std::path::PathBuf,
    asker: Asker,
    (ask, told): (MobilePersonAsk, Sender<(u64, MobileTold)>),
    still_allowed: impl Fn() -> bool,
) {
    let Asker {
        project,
        device,
        client_id,
        id,
    } = asker;
    if !still_allowed() {
        return;
    }
    let tell = |step: MobileTold| {
        let _ = told.try_send((id, step));
    };
    let refuse = |reason: String| tell(MobileTold::Refused { reason });
    let waiting = || {
        gwt::pm_current::load_decisions(&root)
            .map(|queue| queue.items)
            .ok_or_else(|| "Your computer could not read its questions.".to_owned())
    };
    let answer = |question: &str, shown: &str, option| {
        PersonAnswer::new(question, shown, option, &waiting()?).map_err(|error| error.to_string())
    };
    let step = match ask {
        MobilePersonAsk::Look { question } => waiting()
            .and_then(|waiting| look(&question, &waiting).map_err(|error| error.to_string()))
            .map(|whole| MobileTold::Question {
                whole,
                passkey: person.has_passkey(&device),
            }),
        MobilePersonAsk::Sign {
            question,
            shown,
            option,
        } => answer(&question, &shown, option).and_then(|answer| {
            person
                .ask(&answer.answering(&project, &device), Instant::now())
                .map(MobileTold::Sign)
                .map_err(|refusal| refusal.to_string())
        }),
        MobilePersonAsk::Answer {
            question,
            shown,
            option,
            said,
        } => {
            let answer = answer(&question, &shown, option).and_then(|answer| {
                person
                    .confirm(&answer.answering(&project, &device), &said, Instant::now())
                    .map_err(|refusal| refusal.to_string())?;
                let phone = person
                    .name_of(&device)
                    .ok_or_else(|| MobileRefusal::OnComputer.to_string())?;
                Ok((answer, phone))
            });
            match answer {
                Ok((answer, phone)) if still_allowed() => decide(
                    proxy.clone(),
                    root,
                    client_id,
                    project.to_string(),
                    id,
                    answer.decision,
                    DecisionRequest::AnswerOnPhone {
                        text: answer.text,
                        shown: answer.shown,
                        phone,
                    },
                ),
                Ok(_) => {}
                Err(reason) => refuse(reason),
            }
            return;
        }
        MobilePersonAsk::Passkey { id, key } => Passkey::new(&id, &key)
            .ok_or_else(|| "Your computer cannot check this phone's passkey.".to_owned())
            .and_then(|passkey| {
                person
                    .offer(project.as_str(), &device, passkey, Instant::now())
                    .map_err(|refusal| refusal.to_string())
            })
            .map(MobileTold::Sign),
        MobilePersonAsk::Offered { said } => {
            match person.offered(project.as_str(), &device, &said, Instant::now()) {
                Ok(offer) => ask_about_passkey(person, offer, still_allowed, tell),
                Err(refusal) => refuse(refusal.to_string()),
            }
            return;
        }
    };
    match step {
        Ok(step) => tell(step),
        Err(reason) => refuse(reason),
    }
}

/// Only the person at this computer lets a phone answer with its passkey.
fn ask_about_passkey(
    person: &PersonCheck,
    offer: Offer,
    still_allowed: impl Fn() -> bool,
    tell: impl Fn(MobileTold),
) {
    let refuse = |reason: &str| {
        tell(MobileTold::Refused {
            reason: reason.to_owned(),
        });
    };
    tell(MobileTold::Asking {
        code: offer.check_code.clone(),
    });
    let since = Instant::now();
    let answer = consent::ask_about_passkey(&offer, || {
        still_allowed() && since.elapsed() < PASSKEY_WINDOW
    });
    let allowed = matches!(answer, Ok(true)) && still_allowed();
    if let Err(reason) = &answer {
        return refuse(reason);
    }
    match person.settle(offer, allowed, Instant::now()) {
        Ok(()) if allowed => tell(MobileTold::Allowed),
        Ok(()) => refuse("It was not allowed on your computer."),
        Err(error) => {
            tracing::warn!(%error, "a phone's passkey could not be kept");
            refuse("Your computer could not keep this phone's passkey.");
        }
    }
}

/// Write a file from a phone to where the PC's own page puts one that is about
/// to be attached. Nothing of it stays unless all of it came.
fn keep_upload(
    store: &crate::attachment_upload::AttachmentUploadStore,
    upload: &ScreenUpload,
    still_allowed: impl Fn() -> bool,
) {
    let (upload_id, path) = store.allocate_path();
    let kept = write_upload(&path, upload)
        .is_ok_and(|written| written == upload.size && still_allowed())
        && store
            .insert(
                upload_id.clone(),
                crate::attachment_upload::UploadedAttachment {
                    path: path.clone(),
                    filename: upload.name.clone(),
                    mime_type: upload.mime_type.clone(),
                    size: upload.size,
                },
            )
            .is_ok();
    let told = kept
        && upload
            .steps
            .blocking_send(UploadStep::Kept(upload_id.clone()))
            .is_ok();
    // Without the phone nobody knows its name any more.
    if !told {
        let _ = store.take(&upload_id);
        let _ = std::fs::remove_file(&path);
    }
}

fn write_upload(path: &std::path::Path, upload: &ScreenUpload) -> std::io::Result<u64> {
    use std::io::Write as _;
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut file = std::fs::File::create(path)?;
    let mut parts = upload
        .parts
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut written = 0;
    while written < upload.size {
        let Some(part) = parts.blocking_recv() else {
            break;
        };
        file.write_all(&part)?;
        written += part.len() as u64;
        if upload
            .steps
            .blocking_send(UploadStep::Written(written))
            .is_err()
        {
            break;
        }
    }
    file.flush()?;
    Ok(written)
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
            MobileProjectRequest::ScreenUpload { access, upload } => {
                let store = self.attachment_uploads.clone();
                let authority = self.mobile_host.authorization().clone();
                // It takes as long as the phone's connection does, so it holds
                // up none of the workers. Without a thread the phone hears that
                // it failed.
                let _ = std::thread::Builder::new()
                    .name("gwt-phone-file".into())
                    .spawn(move || {
                        let allowed = || access.is_open(&authority, now());
                        keep_upload(&store, &upload, allowed);
                    });
                Vec::new()
            }
            // The event loop hands it on as a page's own request, on the same
            // turn (`mobile_screen_event`).
            MobileProjectRequest::Screen(_) => Vec::new(),
            MobileProjectRequest::Person(request) => {
                self.person_ask_events(*request);
                Vec::new()
            }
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

    /// One step to an answer by the phone's person.
    fn person_ask_events(&self, request: MobilePersonRequest) {
        let (told, id) = (request.told.clone(), request.id);
        let refuse = move |reason: &str| {
            let reason = reason.to_owned();
            let _ = told.try_send((id, MobileTold::Refused { reason }));
        };
        let Some(person) = self.mobile_host.person().cloned() else {
            return refuse("Phone connections are off on your computer.");
        };
        let Some(root) = self.mobile_project_root(request.access.project()) else {
            return refuse("This project is not open on your computer.");
        };
        let authority = self.mobile_host.authorization().clone();
        let proxy = self.proxy.clone();
        // A window waits for a person, who may take their time: it holds up none
        // of the workers.
        let waits = matches!(request.ask, MobilePersonAsk::Offered { .. });
        let work = move || {
            let MobilePersonRequest {
                access,
                client_id,
                id,
                ask,
                told,
            } = request;
            let asker = Asker {
                project: access.project().clone(),
                device: access.device_id(),
                client_id,
                id,
            };
            person_step(&proxy, &person, root, asker, (ask, told), || {
                access.is_open(&authority, now())
            });
        };
        let started = if waits {
            std::thread::Builder::new()
                .name("gwt-phone-passkey".into())
                .spawn(work)
                .map(|_| ())
                .map_err(|error| error.to_string())
        } else {
            self.blocking_tasks.try_spawn(work)
        };
        if let Err(error) = started {
            refuse(&error);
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

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    /// mobile-remote-access AC-055.
    #[test]
    fn a_file_from_a_phone_is_kept_only_whole_and_while_it_may() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let store = crate::attachment_upload::AttachmentUploadStore::new(temp.path().join("in"));
        let send = |sent: &[&[u8]], allowed: bool| {
            let (parts, arriving) = mpsc::channel(8);
            let (steps, mut told) = mpsc::channel(8);
            for part in sent {
                parts.try_send(part.to_vec()).unwrap();
            }
            drop(parts);
            let upload = ScreenUpload {
                name: "a.txt".into(),
                mime_type: None,
                size: 5,
                parts: arriving.into(),
                steps,
            };
            keep_upload(&store, &upload, || allowed);
            drop(upload);
            std::iter::from_fn(move || told.try_recv().ok()).collect::<Vec<_>>()
        };
        let left = || std::fs::read_dir(store.root()).unwrap().count();
        let steps = send(&[b"wo", b"rds"], true);
        let [UploadStep::Written(2), UploadStep::Written(5), UploadStep::Kept(id)] = &steps[..]
        else {
            panic!("{steps:?}");
        };
        let kept = store.take(id).unwrap().unwrap();
        assert_eq!(std::fs::read(&kept.path).unwrap(), b"words");
        assert_eq!((kept.filename.as_str(), kept.size), ("a.txt", 5));
        assert_eq!(left(), 1);
        // It stopped halfway, or its access ended before the end.
        assert_eq!(send(&[b"wo"], true), [UploadStep::Written(2)]);
        assert_eq!(send(&[b"words"], false), [UploadStep::Written(5)]);
        assert_eq!(left(), 1);
        // The phone is gone by the time that the last part is written.
        let (parts, arriving) = mpsc::channel(8);
        let (steps, told) = mpsc::channel(8);
        parts.try_send(b"words".to_vec()).unwrap();
        let upload = ScreenUpload {
            name: "a.txt".into(),
            mime_type: None,
            size: 5,
            parts: arriving.into(),
            steps,
        };
        let mut told = Some(told);
        let told = std::cell::RefCell::new(&mut told);
        keep_upload(&store, &upload, || told.borrow_mut().take().is_some());
        assert_eq!(left(), 1);
    }
}
