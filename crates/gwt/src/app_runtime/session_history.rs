//! Reading a saved agent Session after its window is gone, and going on from
//! it with a few written words (SPEC #3340 FR-013, FR-035).

use gwt::session_history::{
    SessionContinuationRefusal, SessionContinuationView, SessionContinueOutcome,
    SessionHistoryView, SessionRecordView,
};

use super::*;

const UNREADABLE: &str = "This agent's record could not be read.";
const NO_WORK_FOLDER: &str =
    "This agent's work folder is gone, so a file can't be added. Send the text without it.";
/// A pasted log is work for a file, not for a first message.
pub(super) const MAX_MESSAGE_BYTES: usize = 64 * 1024;

impl AppRuntime {
    /// Read one saved Session of this project. The client names a Session it
    /// was shown; the host resolves the conversation store and the output.
    pub(super) fn load_session_history_events(
        &self,
        context: &ProjectContext,
        client_id: ClientId,
        request_id: u64,
        session_id: String,
        before: Option<String>,
        include_output: bool,
    ) -> Vec<OutboundEvent> {
        let Some(state) = self.project_state(context) else {
            return Vec::new();
        };
        let reader = std::sync::Arc::clone(&state.session_history_reader);
        let running = self.running_window_of_session(&session_id).is_some();
        let not_resumed = self.not_resumed.get(&session_id).cloned();
        let sessions_dir = self.sessions_dir.clone();
        let context = context.clone();
        let proxy = self.proxy.for_project(context.clone());
        let reply_client = client_id.clone();
        let reply_session = session_id.clone();
        let spawn = self.blocking_tasks.try_spawn(move || {
            let history = project_session(&sessions_dir, &context, &session_id).map(|session| {
                SessionHistoryView {
                    record: SessionRecordView::new(&session, running, not_resumed, || {
                        session_exact_resume_materializable(&context.project_root, &session)
                    }),
                    conversation: reader
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .read_home_page(&session, before.as_deref()),
                    output_base64: include_output
                        .then(|| gwt::session_output::load(&sessions_dir, &session.id))
                        .flatten()
                        .map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes)),
                }
            });
            proxy.send(UserEvent::Dispatch(vec![history_reply(
                &reply_client,
                request_id,
                session_id,
                history.ok_or_else(|| UNREADABLE.to_owned()),
            )]));
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(error) => vec![history_reply(
                &client_id,
                request_id,
                reply_session,
                Err(error.to_string()),
            )],
        }
    }

    /// Read the steps behind one folded entry of a Session's conversation.
    pub(super) fn load_session_work_events(
        &self,
        context: &ProjectContext,
        client_id: ClientId,
        request_id: u64,
        session_id: String,
        work_id: String,
        before: Option<String>,
    ) -> Vec<OutboundEvent> {
        let Some(state) = self.project_state(context) else {
            return Vec::new();
        };
        let reply = move |work: Result<gwt::pm_conversation::SessionWorkPage, String>,
                          session_id: String| {
            let (work, error) = match work {
                Ok(work) => (Some(work), None),
                Err(error) => (None, Some(error)),
            };
            OutboundEvent::reply(
                &client_id,
                BackendEvent::SessionWork {
                    request_id,
                    session_id,
                    work,
                    error,
                },
            )
        };
        let reader = std::sync::Arc::clone(&state.session_history_reader);
        let sessions_dir = self.sessions_dir.clone();
        let context = context.clone();
        let proxy = self.proxy.for_project(context.clone());
        let worker_reply = reply.clone();
        let worker_session = session_id.clone();
        let spawn = self.blocking_tasks.try_spawn(move || {
            let work = project_session(&sessions_dir, &context, &worker_session)
                .and_then(|session| {
                    reader
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .read_work(&session, &work_id, before.as_deref())
                })
                .ok_or_else(|| "These steps could not be read.".to_owned());
            proxy.send(UserEvent::Dispatch(vec![worker_reply(
                work,
                worker_session,
            )]));
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(error) => vec![reply(Err(error.to_string()), session_id)],
        }
    }

    /// Save uploaded files in the folder where this Session works (SPEC
    /// task-conversation-screen FR-030). The message that goes with them takes
    /// the way it takes without files.
    pub(super) fn stage_session_files_events(
        &self,
        context: &ProjectContext,
        client_id: ClientId,
        request_id: u64,
        session_id: String,
        files: Vec<gwt::FileAttachment>,
    ) -> Vec<OutboundEvent> {
        let sessions_dir = self.sessions_dir.clone();
        let uploads = self.attachment_uploads.clone();
        let proxy = self.proxy.for_project(context.clone());
        let project = context.clone();
        let reply_session = session_id.clone();
        let reply = move |prompt: Result<String, String>| {
            let (prompt, error) = match prompt {
                Ok(prompt) => (Some(prompt), None),
                Err(error) => (None, Some(error)),
            };
            OutboundEvent::reply(
                &client_id,
                BackendEvent::SessionFiles {
                    request_id,
                    session_id: reply_session.clone(),
                    prompt,
                    error,
                },
            )
        };
        let worker_reply = reply.clone();
        let spawn = self.blocking_tasks.try_spawn(move || {
            let prompt = project_session(&sessions_dir, &project, &session_id)
                .ok_or_else(|| UNREADABLE.to_owned())
                .and_then(|session| {
                    if files.is_empty() {
                        return Err("Choose a file first.".into());
                    }
                    if !session.worktree_path.is_dir() {
                        return Err(NO_WORK_FOLDER.into());
                    }
                    let stored = super::home_conversation::store_uploaded_files(
                        &session.worktree_path,
                        session.runtime_target,
                        &uploads,
                        &files,
                    )?;
                    let paths: Vec<_> = stored.into_iter().map(|(_, path)| path).collect();
                    Ok(super::attachments::format_file_attachment_prompt(&paths))
                });
            proxy.send(UserEvent::Dispatch(vec![worker_reply(prompt)]));
        });
        match spawn {
            Ok(()) => Vec::new(),
            Err(error) => vec![reply(Err(error))],
        }
    }

    /// Resume a saved Session with `text` as the first thing its agent reads.
    ///
    /// Every answer says where the text went, so the screen can keep it until
    /// it has really been taken.
    pub(super) fn continue_session_events(
        &mut self,
        context: &ProjectContext,
        client_id: &str,
        operation_id: String,
        session_id: String,
        text: &str,
    ) -> Vec<OutboundEvent> {
        if !self.project_context_is_current(context) {
            return Vec::new();
        }
        let result = |outcome, window_id, message: Option<String>| {
            OutboundEvent::reply(
                client_id,
                BackendEvent::SessionContinueResult {
                    operation_id: operation_id.clone(),
                    session_id: session_id.clone(),
                    outcome,
                    window_id,
                    message,
                },
            )
        };
        let refuse =
            |message: String| vec![result(SessionContinueOutcome::Refused, None, Some(message))];

        let text = text.trim_end_matches(['\r', '\n']);
        if text.trim().is_empty() || text.contains('\0') {
            return refuse("Write something for the agent to read first.".into());
        }
        if text.len() > MAX_MESSAGE_BYTES {
            return refuse("This text is too long. Put it in a file and name the file.".into());
        }
        let Some(session) = project_session(&self.sessions_dir, context, &session_id) else {
            return refuse(UNREADABLE.into());
        };
        if self.running_window_of_session(&session_id).is_some() {
            return refuse(SessionContinuationRefusal::Running.message().into());
        }
        let continuation = SessionContinuationView::new(&session, false, || {
            session_exact_resume_materializable(&context.project_root, &session)
        });
        if let Some(refusal) = continuation.unavailable {
            return refuse(refusal.message().into());
        }

        // The stopped window keeps its place: the agent comes back in it.
        let stopped_window = self.tab(&context.tab_id).and_then(|tab| {
            tab.workspace
                .persisted()
                .windows
                .iter()
                .find(|window| {
                    crate::runtime_support::window_is_agent_pane(window)
                        && window.session_id.as_deref() == Some(session_id.as_str())
                })
                .map(|window| window.id.clone())
        });
        *self.launch_first_message.borrow_mut() = Some(text.to_owned());
        let in_place = stopped_window
            .filter(|_| continuation.keeps_conversation && session.worktree_path.is_dir());
        let mut outcome = SessionContinueOutcome::Started;
        let mut window_id = None;
        let mut failure = None;
        let mut events = match in_place {
            Some(raw_id) => {
                window_id = Some(combined_window_id(&context.tab_id, &raw_id));
                self.restart_agent_window_in_place(&context.tab_id, &raw_id)
                    .unwrap_or_else(|reason| {
                        failure = Some(reason.to_owned());
                        Vec::new()
                    })
            }
            None => {
                if session.linked_issue_number.is_some() {
                    outcome = SessionContinueOutcome::Continuing;
                }
                self.resume_workspace_agent_events(
                    context,
                    client_id,
                    operation_id.clone(),
                    session_id.clone(),
                    None,
                )
            }
        };
        // The shared Resume path answers with its own acknowledgement. This
        // caller owes one answer that also covers the text.
        events.retain(|event| match &event.event {
            BackendEvent::WorkspaceResumeAgentStarted { .. } => false,
            BackendEvent::WorkspaceResumeAgentError { message, .. } => {
                failure = Some(message.clone());
                false
            }
            _ => true,
        });
        let untaken = self.launch_first_message.borrow_mut().take().is_some();
        if untaken && failure.is_none() {
            failure = Some(
                "Another agent already works in this place. The text was not sent to it.".into(),
            );
        }
        events.push(match failure {
            Some(message) => result(SessionContinueOutcome::Refused, None, Some(message)),
            None => result(outcome, window_id, None),
        });
        events
    }

    fn running_window_of_session(&self, session_id: &str) -> Option<&str> {
        self.active_agent_sessions
            .iter()
            .find(|(window_id, active)| {
                active.session_id == session_id
                    && self.window_status(window_id).is_some_and(|status| {
                        !matches!(
                            status,
                            WindowProcessStatus::Stopped | WindowProcessStatus::Error
                        )
                    })
            })
            .map(|(window_id, _)| window_id.as_str())
    }
}

/// The Session record, when it exists and belongs to this project.
fn project_session(
    sessions_dir: &Path,
    context: &ProjectContext,
    session_id: &str,
) -> Option<gwt_agent::Session> {
    let session = gwt_agent::session_ledger::load_session_candidate(sessions_dir, session_id)?;
    (session.id == session_id
        && startup::session_project_scope_hash(&session).as_deref()
            == Some(context.project_key.as_str()))
    .then_some(session)
}

fn history_reply(
    client_id: &str,
    request_id: u64,
    session_id: String,
    history: Result<SessionHistoryView, String>,
) -> OutboundEvent {
    let (history, error) = match history {
        Ok(history) => (Some(Box::new(history)), None),
        Err(error) => (None, Some(error)),
    };
    OutboundEvent::reply(
        client_id,
        BackendEvent::SessionHistory {
            request_id,
            session_id,
            history,
            error,
        },
    )
}
