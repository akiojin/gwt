//! Existing PM receipt, deduplication and physical-input commit boundary.
use super::owner::ProjectRuntime;
use crate::{
    agent_capability::{AgentCapabilityGrant, AgentCapabilityIssuer, AgentPmSendResponder},
    pm_registry,
    project_transport::OutboundEvent,
    BackendEvent, WindowPreset, WindowProcessStatus,
};
use std::{
    path::Path,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PmWakeRequest {
    pub target: super::owner::CloseExactRequest,
    pub prompt: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PmWakeWrite {
    Injected,
    Deferred,
}
impl PmWakeRequest {
    fn delivery_prompt(&self, root: &Path) -> String {
        format!(
            "{}{}\r",
            self.prompt.trim_end_matches('\r'),
            open_escalation_prompt_section(root)
        )
    }
}
impl ProjectRuntime {
    pub(super) fn wake_pm(&mut self, request: PmWakeRequest) -> Result<PmWakeWrite, String> {
        let target = &request.target;
        let runtime = self
            .panes
            .get(&target.pane_id)
            .ok_or("PM pane is no longer owned")?;
        if runtime.incarnation != target.incarnation
            || runtime.identity != target.identity
            || runtime.session.as_ref().map(|session| session.id.as_str())
                != target.session_id.as_deref()
        {
            return Err("PM pane or exact Session changed".into());
        }
        let registered = pm_registry::load_pm_prefs(&pm_registry::pm_prefs_path_for_repo_path(
            &self.project_root,
        ))
        .map_err(|error| error.to_string())?
        .registration;
        if !registered.is_some_and(|registration| {
            Some(registration.session_id.as_str()) == target.session_id.as_deref()
        }) {
            return Err("PM wake target is not the registered project PM".into());
        }
        let pane = runtime.pane.lock().map_err(|error| error.to_string())?;
        if pane.has_unsent_user_input() {
            self.pending_pm_wakes
                .insert(target.pane_id.clone(), request.clone());
            return Ok(PmWakeWrite::Deferred);
        }
        let pty = pane.shared_pty();
        drop(pane);
        let reservation = pty
            .reserve_input_transaction()
            .map_err(|error| error.to_string())?;
        let prompt = request.delivery_prompt(&self.project_root);
        let (body, submit) = split_pane_submit(&prompt);
        if !body.is_empty() {
            reservation
                .write_input(body.as_bytes())
                .map_err(|error| error.to_string())?;
        }
        let submit = submit.map(str::to_owned);
        let worker = thread::Builder::new()
            .name("project-pm-wake".into())
            .spawn(move || {
                if let Some(submit) = submit {
                    thread::sleep(Duration::from_millis(400));
                    if let Err(error) = reservation.write_input(submit.as_bytes()) {
                        tracing::warn!(%error, "PM wake submit failed");
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        self.input_workers.push(worker);
        self.pending_pm_wakes.remove(&target.pane_id);
        Ok(PmWakeWrite::Injected)
    }
    pub(super) fn flush_pending_pm_wake(&mut self, pane_id: &str) {
        let Some(request) = self.pending_pm_wakes.get(pane_id).cloned() else {
            return;
        };
        if let Err(error) = self.wake_pm(request) {
            self.pending_pm_wakes.remove(pane_id);
            tracing::warn!(pane_id, %error, "held PM wake delivery failed");
        }
    }
}

/// How much of one escalation body reaches the wake prompt.
///
/// Enough to tell a fresh-launch request from a spec ruling from a tool bug,
/// short enough that five of them still fit on the single physical line a pane
/// injection has to be.
const ESCALATION_PROMPT_BODY_CHARS: usize = 220;

/// Cap on escalations quoted in one prompt. Beyond this the PM should read
/// `issue.monitor.status` rather than a wall of text.
const ESCALATION_PROMPT_MAX_ROWS: usize = 5;

/// Keep unknown subjects visible; retire only proven terminal or replaced sessions.
fn current_open_escalations(
    project_root: &Path,
) -> Vec<gwt_core::board_escalation::BoardEscalation> {
    let Ok(store) = gwt_core::coordination::load_escalation_store(project_root) else {
        return Vec::new();
    };
    store
        .open_escalations()
        .into_iter()
        .filter(|escalation| {
            let Some(session_id) = escalation.origin_session_id.as_deref() else {
                return true;
            };
            let path = gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml"));
            let Ok(session) = gwt_agent::Session::load(&path) else {
                return true;
            };
            if session.id != session_id {
                return true;
            }
            if matches!(
                session.status,
                gwt_agent::AgentStatus::Stopped | gwt_agent::AgentStatus::Interrupted
            ) {
                return false;
            }
            let Some(owner) = session.linked_issue_number else {
                return true;
            };
            if !escalation.owner_issue_numbers().contains(&owner) {
                return true;
            }
            !crate::cli::execution_state::load(&session.worktree_path)
                .ok()
                .flatten()
                .is_some_and(|record| {
                    crate::cli::execution_state::integrity_ok(&record)
                        && record.owner_number == owner
                        && record.primary_session_id != session_id
                })
        })
        .collect()
}

/// Issue #3655 AC-5 / AC-9: every open unblock request, with its body, as a
/// suffix for a PM wake prompt.
///
/// The failure this closes: the Board's own timeline said nothing but
/// "ready for the next instruction", so a PM reading Board history could not
/// tell a finished agent from a stuck one, and had to read panes one by one to
/// find out. The blocker text now travels with the wake itself. It is read
/// from the escalation index — a file — so it still arrives when `pane.read`
/// is failing (#3629).
///
/// Rendered on one physical line: the prompt is typed into a pane, and an
/// embedded newline would submit it half-written.
pub fn open_escalation_prompt_section(project_root: &Path) -> String {
    let open = current_open_escalations(project_root);
    if open.is_empty() {
        return String::new();
    }
    let shown = open.len().min(ESCALATION_PROMPT_MAX_ROWS);
    let lines = gwt_core::board_escalation::render_open_escalation_lines(
        &open[..shown],
        ESCALATION_PROMPT_BODY_CHARS,
    );
    let overflow = if open.len() > shown {
        format!(" (+{} more in issue.monitor.status)", open.len() - shown)
    } else {
        String::new()
    };
    format!(
        " UNRESOLVED BLOCKED ESCALATIONS ({count}){overflow} — decide fresh launch / spec ruling / \
         tool fix for each, then post the resolution with params.resolves: {lines}",
        count = open.len(),
        lines = lines.join(" || "),
    )
}

/// Whether any agent currently has a standing unblock request.
pub fn has_open_board_escalations(project_root: &Path) -> bool {
    !current_open_escalations(project_root).is_empty()
}

const PM_DELIVERY_MAX_BODY_BYTES: usize = 16 * 1024;

/// Reserved before the operation deadline for terminalizing the operation.
/// The receipt commit takes a file lock and an fsync under the same scoped
/// deadline, and the reply still has to reach the origin socket before the
/// server's acceptance deadline — spending the budget down to the last
/// millisecond would turn a clean `unverified` answer back into a timeout.
const PM_DELIVERY_TERMINAL_MARGIN: Duration = Duration::from_millis(500);

/// How often the durable receipt is re-read while waiting for the target's
/// acknowledgement.
const PM_DELIVERY_ACK_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// The one reason text for a delivery whose acknowledgement never arrived.
/// Both the body and its submit terminator reached the pane on this path, so
/// it must not claim the body is staged (Issue #3608 AC-3); the durable
/// receipt stays the authority, which is why a fresh operation is the wrong
/// response.
const PM_DELIVERY_UNVERIFIED_REASON: &str =
    "PM pane submit was not acknowledged within the delivery window; the prompt was written and \
     submitted to the pane, and the durable receipt records the final outcome — do not retry with \
     a new operation";

/// Wait for the target Session's acknowledgement to reach the durable receipt,
/// and report the operation's latest durable status.
///
/// Verification is asynchronous and out-of-process: the acknowledgement is
/// written by the target's own `UserPromptSubmit` hook, which has to start,
/// run its steps, and commit — routinely far longer than the submit-retry
/// budget. Issue #3608 recorded the consequence live (`prepared 02:40:38 →
/// ambiguous 02:40:39 → verified 02:40:40`): a delivery that had already been
/// submitted was terminalized as unverified one second before its
/// acknowledgement landed, with most of the operation's budget still unspent.
/// So the wait runs to the deadline and returns early only once the operation
/// is durably terminal.
fn await_pm_delivery_status(
    receipt_path: &Path,
    operation_id: &str,
    poll_deadline: Instant,
) -> Result<pm_registry::PmDeliveryReceiptStatus, String> {
    loop {
        let status = pm_registry::pm_delivery_receipt_for_operation(receipt_path, operation_id)
            .map_err(|error| format!("PM delivery receipt is unavailable: {error}"))?
            .map(|receipt| receipt.status)
            .unwrap_or(pm_registry::PmDeliveryReceiptStatus::Prepared);
        if status != pm_registry::PmDeliveryReceiptStatus::Prepared
            || Instant::now() >= poll_deadline
        {
            return Ok(status);
        }
        thread::sleep(
            PM_DELIVERY_ACK_POLL_INTERVAL
                .min(poll_deadline.saturating_duration_since(Instant::now())),
        );
    }
}

const PANE_SUBMIT_SETTLE: Duration = Duration::from_millis(400);
fn split_pane_submit(text: &str) -> (&str, Option<&str>) {
    for terminator in ["\r\n", "\r", "\n"] {
        if let Some(body) = text.strip_suffix(terminator) {
            return (body, Some(terminator));
        }
    }
    (text, None)
}

/// Result of a body-once, submit-until-verified delivery. Verification is a
/// semantic target acknowledgement, never merely a successful PTY write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifiedPaneSubmitOutcome {
    Verified { submit_attempts: usize },
    Unverified { submit_attempts: usize },
}

/// Write the prompt body once, then retry only its submit terminator until the
/// injected semantic acknowledgement says the exact target turn started.
pub fn drive_verified_pane_submit(
    text: &str,
    max_submit_attempts: usize,
    mut write: impl FnMut(&[u8]) -> Result<(), String>,
    mut settle: impl FnMut(Duration),
    mut is_verified: impl FnMut() -> Result<bool, String>,
) -> Result<VerifiedPaneSubmitOutcome, String> {
    let (body, submit) = split_pane_submit(text);
    if !body.is_empty() {
        write(body.as_bytes())?;
    }
    let Some(submit) = submit else {
        return Ok(VerifiedPaneSubmitOutcome::Verified { submit_attempts: 0 });
    };

    // Give the TUI composer time to consume the body before the first submit.
    settle(PANE_SUBMIT_SETTLE);
    for submit_attempts in 1..=max_submit_attempts {
        if submit_attempts > 1 && is_verified()? {
            return Ok(VerifiedPaneSubmitOutcome::Verified {
                submit_attempts: submit_attempts - 1,
            });
        }
        write(submit.as_bytes())?;
        // Every submit, including the final attempt, receives a full semantic
        // ACK grace period before the operation can become Ambiguous.
        settle(PANE_SUBMIT_SETTLE);
        if is_verified()? {
            return Ok(VerifiedPaneSubmitOutcome::Verified { submit_attempts });
        }
    }
    Ok(VerifiedPaneSubmitOutcome::Unverified {
        submit_attempts: max_submit_attempts,
    })
}

impl ProjectRuntime {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn authenticated_pm_pane_send_input_events(
        &mut self,
        issuer: &AgentCapabilityIssuer,
        client_id: String,
        grant: AgentCapabilityGrant,
        operation_id: &str,
        window_id: &str,
        text: &str,
        responder: Option<AgentPmSendResponder>,
    ) -> Vec<OutboundEvent> {
        let finish = |status: &str, reason: Option<String>| {
            let event = BackendEvent::PmMessageSendResult {
                operation_id: operation_id.to_string(),
                status: status.to_string(),
                window_id: Some(window_id.to_string()),
                reason,
            };
            if let Some(responder) = responder.as_ref() {
                let _ = responder.send(event);
                Vec::new()
            } else {
                vec![OutboundEvent::reply(client_id.clone(), event)]
            }
        };
        if uuid::Uuid::parse_str(operation_id)
            .ok()
            .is_none_or(|parsed| parsed.hyphenated().to_string() != operation_id)
        {
            return finish(
                "failed",
                Some("pm.message.send requires a canonical operation UUID".to_string()),
            );
        }
        if !issuer.grant_is_current(&grant)
            || responder
                .as_ref()
                .is_some_and(|responder| !responder.mutation_is_current())
        {
            return finish(
                "failed",
                Some("pm.message.send capability is stale".to_string()),
            );
        }

        let project_root = grant.principal().canonical_project_root().to_path_buf();
        let principal_session_id = grant.principal().session_id().to_string();
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(&project_root);
        let registration = match pm_registry::load_pm_prefs(&prefs_path) {
            Ok(prefs) => prefs.registration,
            Err(error) => {
                return finish(
                    "failed",
                    Some(format!(
                        "pm.message.send registration is unreadable: {error}"
                    )),
                )
            }
        };
        let Some(registration) =
            registration.filter(|registration| registration.session_id == principal_session_id)
        else {
            return finish(
                "failed",
                Some("pm.message.send caller is not the live registered PM".to_string()),
            );
        };
        let principal_window_id = self
            .panes
            .iter()
            .find(|(id, pane)| {
                pane.session
                    .as_ref()
                    .is_some_and(|session| session.id == principal_session_id)
                    && matches!(
                        self.window_status(id),
                        Some(
                            WindowProcessStatus::Running
                                | WindowProcessStatus::Idle
                                | WindowProcessStatus::Waiting
                        )
                    )
            })
            .map(|(id, _)| id.clone());
        let Some(principal_window_id) = principal_window_id else {
            return finish(
                "failed",
                Some("pm.message.send caller is not the live registered PM".into()),
            );
        };
        let principal_pty = match self
            .pty_writers
            .read()
            .ok()
            .and_then(|writers| writers.get(&principal_window_id).cloned())
        {
            Some(pty) => pty,
            None => {
                return finish(
                    "failed",
                    Some("pm.message.send caller has no live PTY".into()),
                )
            }
        };

        let Some(body) = text.strip_suffix('\r') else {
            return finish(
                "failed",
                Some(
                    "pm.message.send requires one line terminated by a carriage return".to_string(),
                ),
            );
        };
        if body.len() > PM_DELIVERY_MAX_BODY_BYTES {
            return finish(
                "failed",
                Some(format!(
                    "pm.message.send body exceeds the {PM_DELIVERY_MAX_BODY_BYTES}-byte limit"
                )),
            );
        }
        let protected_prompt = match pm_registry::protected_pm_delivery_prompt(operation_id, body) {
            Ok(prompt) => prompt,
            Err(error) => return finish("failed", Some(error.to_string())),
        };
        let target = self.panes.get(window_id).and_then(|pane| {
            let session = pane.session.as_ref()?;
            let active = self.active_agent_sessions.get(window_id)?;
            Some((
                active.tab_id.clone(),
                WindowPreset::Agent,
                self.window_status(window_id)
                    .unwrap_or(WindowProcessStatus::Stopped),
                Some(session.id.clone()),
                pm_registry::pane_is_pm(
                    &project_root,
                    Some(&session.worktree_path),
                    Some(&session.id),
                ),
            ))
        });
        let target_session_id = target
            .as_ref()
            .and_then(|(_, _, _, session_id, _)| session_id.clone());
        let self_delivery_reason = (target_session_id.as_deref() == Some(principal_session_id.as_str())
            || target.as_ref().is_some_and(|(_, _, _, _, is_pm)| *is_pm))
            .then(|| format!("pm.message.send refused self-delivery to PM pane {window_id}; choose an implementation_agent from pane.list"));
        let target_is_live_agent = target.as_ref().is_some_and(
            |(target_tab_id, target_preset, target_status, target_session_id, _)| {
                matches!(
                    target_status,
                    WindowProcessStatus::Running
                        | WindowProcessStatus::Idle
                        | WindowProcessStatus::Waiting
                ) && target_session_id
                    .as_deref()
                    .is_some_and(|target_session_id| {
                        self.active_agent_sessions
                            .get(window_id)
                            .is_some_and(|session| {
                                let exact_prompt_ack = matches!(
                                    target_preset,
                                    WindowPreset::Claude | WindowPreset::Codex
                                ) || (*target_preset == WindowPreset::Agent
                                    && matches!(session.agent_id.as_str(), "claude" | "codex"));
                                exact_prompt_ack
                                    && session.window_id == window_id
                                    && session.tab_id == *target_tab_id
                                    && session.session_id == target_session_id
                            })
                    })
            },
        );
        let expected_pty = if target_is_live_agent {
            self.pty_writers
                .read()
                .ok()
                .and_then(|writers| writers.get(window_id).map(|entry| Arc::clone(entry)))
        } else {
            None
        };

        let operation_id = operation_id.to_string();
        let window_id = window_id.to_string();
        let body_sha256 = pm_registry::pm_delivery_prompt_sha256(body);
        let receipt_path = pm_registry::pm_delivery_receipts_path_for_repo_path(&project_root);
        let writers = Arc::clone(&self.pty_writers);
        let issuer = issuer.clone();
        let worker_responder = responder.clone();
        let worker_client_id = client_id.clone();
        let output = self.outbound.clone();
        let worker_operation_id = operation_id.clone();
        let worker_window_id = window_id.clone();
        let spawn = thread::Builder::new().name("pm-pane-delivery".into()).spawn(move || {
            let send_terminal = |status: &str, reason: Option<String>| {
                let event = BackendEvent::PmMessageSendResult {
                    operation_id: worker_operation_id.clone(),
                    status: status.to_string(),
                    window_id: Some(worker_window_id.clone()),
                    reason,
                };
                if let Some(responder) = worker_responder.as_ref() {
                    let _ = responder.send(event);
                } else {
                    let _ = output.send(super::owner::ProjectRuntimeOutput::Frontend(OutboundEvent::reply(worker_client_id.clone(), event)));
                }
            };
            let deadline = worker_responder
                .as_ref()
                .map(AgentPmSendResponder::deadline)
                .unwrap_or_else(|| Instant::now() + Duration::from_secs(2));
            let _operation_deadline =
                gwt_core::operation_deadline::ScopedOperationDeadline::enter(deadline);
            // The whole budget is available for the acknowledgement; only the
            // terminal receipt commit and the reply are held back.
            let ack_deadline = deadline
                .checked_sub(PM_DELIVERY_TERMINAL_MARGIN)
                .unwrap_or(deadline);
            let mut body_attempted = false;
            let mut receipt_prepared = false;
            let mut receipt_terminalized = false;
            let mut durable_target_session_id = target_session_id.clone();
            let prepare = pm_registry::pm_delivery_receipt_for_operation(
                &receipt_path,
                &worker_operation_id,
            )
            .map_err(|error| format!("PM delivery receipt replay failed: {error}"))
            .and_then(|existing| {
                if let Some(existing) = existing {
                    if existing.principal_session_id != principal_session_id
                        || existing.target_window_id != worker_window_id
                        || existing.body_sha256 != body_sha256
                    {
                        return Err(
                            "PM delivery operation identity conflicts with its durable receipt"
                                .to_string(),
                        );
                    }
                    durable_target_session_id = Some(existing.target_session_id);
                    return Ok(pm_registry::PmDeliveryPrepareOutcome::Existing(
                        existing.status,
                    ));
                }
                let target_session_id = durable_target_session_id.as_ref().ok_or_else(|| {
                    "pm.message.send refused: target is not an authorized live agent pane"
                        .to_string()
                })?;
                if self_delivery_reason.is_none() && (!target_is_live_agent || expected_pty.is_none()) {
                    return Err(
                        "pm.message.send refused: target is not an authorized live agent pane"
                            .to_string(),
                    );
                }
                let prepared = pm_registry::PmDeliveryReceipt {
                    operation_id: worker_operation_id.clone(),
                    recorded_at: chrono::Utc::now()
                        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                    status: pm_registry::PmDeliveryReceiptStatus::Prepared,
                    principal_session_id: principal_session_id.clone(),
                    target_window_id: worker_window_id.clone(),
                    target_session_id: target_session_id.clone(),
                    body_sha256: body_sha256.clone(),
                    reason: None,
                };
                pm_registry::prepare_pm_delivery_receipt(&receipt_path, &prepared)
                    .map_err(|error| format!("PM delivery receipt Prepared commit failed: {error}"))
            });
            let result = match prepare {
                Ok(pm_registry::PmDeliveryPrepareOutcome::Prepared) => {
                    if let Some(reason) = self_delivery_reason.as_deref() {
                        match pm_registry::finish_pm_delivery_receipt(
                            &receipt_path, &worker_operation_id,
                            durable_target_session_id.as_deref().expect("Prepared target Session"),
                            &body_sha256, pm_registry::PmDeliveryReceiptStatus::Refused, Some(reason),
                        ) {
                            Ok(pm_registry::PmDeliveryReceiptStatus::Refused) => send_terminal("refused", Some(reason.to_string())),
                            Ok(_) => send_terminal("failed", Some("PM self-delivery receipt changed before refusal".to_string())),
                            Err(error) => send_terminal("failed", Some(format!("PM self-delivery refusal receipt commit failed: {error}"))),
                        }
                        return;
                    }
                    receipt_prepared = true;
                    let delivery_target_session_id = durable_target_session_id
                        .clone()
                        .expect("Prepared PM delivery has a target Session");
                    expected_pty
                        .as_ref()
                        .cloned()
                        .ok_or_else(|| {
                            "pm.message.send refused: target is not an authorized live agent pane"
                                .to_string()
                        })
                        .and_then(|expected_pty| {
                        let reservation = Arc::clone(&expected_pty)
                            .reserve_input_transaction()
                            .map_err(|error| {
                                format!("PM pane input transaction unavailable: {error}")
                            })?;
                        drive_verified_pane_submit(
                            &protected_prompt,
                            2,
                            |bytes| {
                                reservation
                                    .write_input_authorized(bytes, |commit| {
                                        if Instant::now() >= deadline
                                            || worker_responder.as_ref().is_some_and(|responder| {
                                                !responder.mutation_is_current()
                                            })
                                        {
                                            return Err(gwt_terminal::TerminalError::PtyIoError {
                                                details: "PM delivery deadline expired before input mutation"
                                                    .to_string(),
                                            });
                                        }
                                        let current_registration =
                                            pm_registry::load_pm_prefs(&prefs_path)
                                                .map_err(|error| {
                                                    gwt_terminal::TerminalError::PtyIoError {
                                                        details: format!(
                                                            "PM registration revalidation failed: {error}"
                                                        ),
                                                    }
                                                })?
                                                .registration;
                                        if current_registration.as_ref() != Some(&registration) {
                                            return Err(gwt_terminal::TerminalError::PtyIoError {
                                                details: "registered PM authority changed before input mutation"
                                                    .to_string(),
                                            });
                                        }
                                        {
                                            let current = writers.read().map_err(|_| {
                                                gwt_terminal::TerminalError::PtyIoError {
                                                    details: "PM delivery PTY registry is unavailable"
                                                        .to_string(),
                                                }
                                            })?;
                                            if !current
                                                .get(&worker_window_id)
                                                .is_some_and(|entry| Arc::ptr_eq(entry, &expected_pty))
                                                || !current
                                                    .get(&principal_window_id)
                                                    .is_some_and(|entry| {
                                                        Arc::ptr_eq(entry, &principal_pty)
                                                    })
                                            {
                                                return Err(
                                                    gwt_terminal::TerminalError::PtyIoError {
                                                        details: "PM caller or target runtime generation changed"
                                                            .to_string(),
                                                    },
                                                );
                                            }
                                        }
                                        if Instant::now() >= deadline
                                            || worker_responder.as_ref().is_some_and(|responder| {
                                                !responder.mutation_is_current()
                                            })
                                        {
                                            return Err(gwt_terminal::TerminalError::PtyIoError {
                                                details: "PM delivery deadline expired before input commit"
                                                    .to_string(),
                                            });
                                        }
                                        if !issuer.commit_mutation_if_current(&grant, || {
                                            worker_responder.as_ref().is_none_or(
                                                AgentPmSendResponder::try_commit_mutation,
                                            )
                                        }) {
                                            return Err(
                                                gwt_terminal::TerminalError::PtyIoError {
                                                    details: "PM capability or origin changed before input mutation"
                                                        .to_string(),
                                                },
                                            );
                                        }
                                        let mut mark_attempted = || {
                                            if bytes != b"\r" {
                                                body_attempted = true;
                                            }
                                        };
                                        commit(&mut mark_attempted)
                                    })
                                    .map_err(|error| error.to_string())
                            },
                            |settle| {
                                let remaining = deadline.saturating_duration_since(Instant::now());
                                thread::sleep(settle.min(remaining));
                            },
                            || {
                                pm_registry::pm_delivery_receipt_for_operation(
                                    &receipt_path,
                                    &worker_operation_id,
                                )
                                    .map_err(|error| {
                                        format!(
                                            "PM delivery acknowledgement is unavailable: {error}"
                                        )
                                    })
                                    .map(|receipt| {
                                        receipt.is_some_and(|receipt| {
                                            receipt.target_session_id
                                                == delivery_target_session_id
                                                && receipt.body_sha256 == body_sha256
                                                && receipt.status
                                                    == pm_registry::PmDeliveryReceiptStatus::Verified
                                        })
                                    })
                            },
                        )
                    })
                }
                Ok(pm_registry::PmDeliveryPrepareOutcome::Existing(
                    pm_registry::PmDeliveryReceiptStatus::Verified,
                )) => {
                    receipt_terminalized = true;
                    Ok(VerifiedPaneSubmitOutcome::Verified {
                        submit_attempts: 0,
                    })
                }
                Ok(pm_registry::PmDeliveryPrepareOutcome::Existing(
                    pm_registry::PmDeliveryReceiptStatus::Prepared,
                )) => {
                    let target_session_id = durable_target_session_id
                        .as_ref()
                        .expect("existing Prepared has a target Session");
                    match await_pm_delivery_status(
                        &receipt_path,
                        &worker_operation_id,
                        ack_deadline,
                    ) {
                        Err(error) => Err(error),
                        Ok(pm_registry::PmDeliveryReceiptStatus::Verified) => {
                            receipt_terminalized = true;
                            Ok(VerifiedPaneSubmitOutcome::Verified {
                                submit_attempts: 0,
                            })
                        }
                        Ok(pm_registry::PmDeliveryReceiptStatus::Ambiguous) => {
                            receipt_terminalized = true;
                            Ok(VerifiedPaneSubmitOutcome::Unverified {
                                submit_attempts: 0,
                            })
                        }
                        Ok(pm_registry::PmDeliveryReceiptStatus::Refused) => {
                            let reason = pm_registry::pm_delivery_receipt_for_operation(&receipt_path, &worker_operation_id)
                                .ok().flatten().and_then(|receipt| receipt.reason)
                                .unwrap_or_else(|| format!("PM delivery operation was already refused for {worker_window_id}"));
                            send_terminal("refused", Some(reason));
                            return;
                        }
                        Ok(pm_registry::PmDeliveryReceiptStatus::Prepared) => match pm_registry::finish_pm_delivery_receipt(
                        &receipt_path,
                        &worker_operation_id,
                        target_session_id,
                        &body_sha256,
                        pm_registry::PmDeliveryReceiptStatus::Ambiguous,
                        Some("response_lost_after_prepare"),
                    )
                    .map_err(|error| {
                        format!("PM delivery replay could not terminalize Prepared: {error}")
                    }) {
                        Ok(pm_registry::PmDeliveryReceiptStatus::Verified) => {
                            receipt_terminalized = true;
                            Ok(VerifiedPaneSubmitOutcome::Verified {
                                submit_attempts: 0,
                            })
                        }
                        Ok(_) => {
                            receipt_terminalized = true;
                            Ok(VerifiedPaneSubmitOutcome::Unverified {
                                submit_attempts: 0,
                            })
                        }
                        Err(error) => Err(error),
                    },
                    }
                }
                Ok(pm_registry::PmDeliveryPrepareOutcome::Existing(
                    pm_registry::PmDeliveryReceiptStatus::Ambiguous,
                )) => {
                    receipt_terminalized = true;
                    Ok(VerifiedPaneSubmitOutcome::Unverified {
                        submit_attempts: 0,
                    })
                }
                Ok(pm_registry::PmDeliveryPrepareOutcome::Existing(
                    pm_registry::PmDeliveryReceiptStatus::Refused,
                )) => {
                    let reason = pm_registry::pm_delivery_receipt_for_operation(&receipt_path, &worker_operation_id)
                        .ok().flatten().and_then(|receipt| receipt.reason)
                        .unwrap_or_else(|| format!("PM delivery operation was already refused for {worker_window_id}"));
                    send_terminal("refused", Some(reason));
                    return;
                }
                Err(error) => Err(error),
            };

            match result {
                Ok(VerifiedPaneSubmitOutcome::Verified { .. }) => {
                    send_terminal("delivered", None)
                }
                Ok(VerifiedPaneSubmitOutcome::Unverified { .. }) => {
                    let target_session_id = durable_target_session_id
                        .as_deref()
                        .expect("Prepared PM delivery has a target Session");
                    // Issue #3608: exhausting the submit retries is not the end
                    // of the operation. The acknowledgement crosses a process
                    // boundary and regularly lands after them, so spend the
                    // rest of the budget waiting for it before terminalizing.
                    let _ = await_pm_delivery_status(
                        &receipt_path,
                        &worker_operation_id,
                        ack_deadline,
                    );
                    match pm_registry::finish_pm_delivery_receipt(
                        &receipt_path,
                        &worker_operation_id,
                        target_session_id,
                        &body_sha256,
                        pm_registry::PmDeliveryReceiptStatus::Ambiguous,
                        Some("submit_unverified"),
                    ) {
                        Ok(pm_registry::PmDeliveryReceiptStatus::Verified) => {
                            send_terminal("delivered", None)
                        }
                        _ => send_terminal(
                            "unverified",
                            Some(PM_DELIVERY_UNVERIFIED_REASON.to_string()),
                        ),
                    }
                }
                Err(mut error) => {
                    let mut verified_during_finalization = false;
                    if receipt_prepared && !receipt_terminalized {
                        let target_session_id = durable_target_session_id
                            .as_deref()
                            .expect("Prepared PM delivery has a target Session");
                        let status = if body_attempted {
                            pm_registry::PmDeliveryReceiptStatus::Ambiguous
                        } else {
                            pm_registry::PmDeliveryReceiptStatus::Refused
                        };
                        match pm_registry::finish_pm_delivery_receipt(
                            &receipt_path,
                            &worker_operation_id,
                            target_session_id,
                            &body_sha256,
                            status,
                            Some(if body_attempted {
                                "body_staged_or_unknown"
                            } else {
                                "mutation_refused"
                            }),
                        ) {
                            Ok(pm_registry::PmDeliveryReceiptStatus::Verified) => {
                                verified_during_finalization = true;
                            }
                            Ok(_) => {}
                            Err(receipt_error) => {
                                error.push_str(&format!(
                                    "; PM delivery receipt terminal commit failed: {receipt_error}"
                                ));
                            }
                        }
                    }
                    if verified_during_finalization {
                        send_terminal("delivered", None);
                        return;
                    }
                    if body_attempted {
                        error.push_str(
                            "; prompt body may be staged — do not retry with a new operation",
                        );
                    }
                    send_terminal("failed", Some(error));
                }
            }
        });
        match spawn {
            Ok(worker) => {
                self.input_workers.retain(|worker| !worker.is_finished());
                self.input_workers.push(worker);
            }
            Err(error) => {
                return finish(
                    "failed",
                    Some(format!("pm.message.send worker unavailable: {error}")),
                )
            }
        }
        Vec::new()
    }
}

pub fn record_pm_crash(project_root: &Path, session_id: &str) -> bool {
    let prefs_path = pm_registry::pm_prefs_path_for_repo_path(project_root);
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let respawn_now = match pm_registry::mutate_pm_prefs(&prefs_path, |prefs| {
        let registration = prefs.registration.as_mut()?;
        if registration.session_id != session_id {
            return None;
        }
        Some(pm_registry::apply_pm_crash_backoff(registration, &now))
    }) {
        Ok((_, Some(respawn_now))) => respawn_now,
        Ok((_, None)) => return false,
        Err(error) => {
            tracing::warn!(%error, "failed to record PM crash backoff");
            return false;
        }
    };
    respawn_now
}

impl ProjectRuntime {
    pub(super) fn record_owned_pm_crash(&self, target: &super::owner::CloseExactRequest) {
        let Some(session_id) = target.session_id.as_deref() else {
            return;
        };
        if record_pm_crash(&self.project_root, session_id) {
            let _ = self
                .outbound
                .send(super::owner::ProjectRuntimeOutput::PmEnsureRequested {
                    target: target.clone(),
                });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate as gwt;
    use crate::project_runtime::{
        owner::{ProjectRuntimeConfig, ProjectRuntimeOutput},
        workspace::ActiveAgentSession,
    };
    use gwt_core::test_support::{env_lock as env_test_lock, ScopedEnvVar};
    use std::{collections::HashMap, fs, path::PathBuf};
    use tempfile::tempdir;
    struct TestOwner(ProjectRuntime);
    impl std::ops::Deref for TestOwner {
        type Target = ProjectRuntime;
        fn deref(&self) -> &ProjectRuntime {
            &self.0
        }
    }
    impl std::ops::DerefMut for TestOwner {
        fn deref_mut(&mut self) -> &mut ProjectRuntime {
            &mut self.0
        }
    }
    impl Drop for TestOwner {
        fn drop(&mut self) {
            let ids = self.panes.keys().cloned().collect::<Vec<_>>();
            for id in ids {
                let _ = self.teardown_owned_pane(&id);
            }
        }
    }
    fn pm_wake_fixture(temp: &tempfile::TempDir) -> (PathBuf, TestOwner, String) {
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        for args in [
            vec!["init", "-q"],
            vec![
                "remote",
                "add",
                "origin",
                "https://github.com/example/pm-owner.git",
            ],
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap()
                .status
                .success());
        }
        let issuer = AgentCapabilityIssuer::for_test(
            "http://127.0.0.1/hook",
            "ws://127.0.0.1/ws",
            "ws://127.0.0.1/agent",
        );
        let (output, _) = tokio::sync::mpsc::unbounded_channel::<ProjectRuntimeOutput>();
        let (owner, _) = ProjectRuntime::initialize(
            ProjectRuntimeConfig {
                project_root: repo.clone(),
                sessions_dir: gwt_core::paths::gwt_sessions_dir(),
                profile_config_path: temp.path().join("config.toml"),
            },
            issuer,
            output,
        )
        .unwrap();
        pm_registry::try_register_pm(
            &pm_registry::pm_prefs_path_for_repo_path(&repo),
            pm_registry::PmRegistration {
                session_id: "pm-session-live".into(),
                agent_id: "claude".into(),
                worktree_path: repo.display().to_string(),
                created_at: Some("2026-08-03T00:00:00Z".into()),
                consecutive_crashes: 0,
                next_not_before: None,
            },
            |_| false,
        )
        .unwrap();
        (repo, TestOwner(owner), "tab-1::pm-window".into())
    }
    fn insert_test_pane_runtime(runtime: &mut TestOwner, id: &str) {
        let root = runtime.project_root.clone();
        let session_id = if id.ends_with("pm-window") {
            "pm-session-live"
        } else {
            "other-session"
        };
        let mut session = gwt_agent::Session::new(&root, "main", gwt_agent::AgentId::ClaudeCode);
        session.id = session_id.into();
        session.save(&runtime.sessions_dir).unwrap();
        let (command, args) = if cfg!(windows) {
            (
                "cmd",
                vec!["/d".into(), "/c".into(), "set /p input=".into()],
            )
        } else {
            ("/bin/cat", Vec::new())
        };
        let pane = gwt_terminal::Pane::new(
            id.into(),
            command.into(),
            args,
            80,
            24,
            HashMap::new(),
            Some(root.clone()),
        )
        .unwrap();
        runtime.install_owned_pane(
            id,
            super::super::owner::next_window_runtime_incarnation(),
            pane,
            Some(session),
            None,
        );
        runtime
            .window_pty_statuses
            .insert(id.into(), WindowProcessStatus::Running);
        runtime.active_agent_sessions.insert(
            id.into(),
            ActiveAgentSession {
                window_id: id.into(),
                session_id: session_id.into(),
                agent_id: "claude".into(),
                branch_name: "main".into(),
                display_name: "Claude".into(),
                worktree_path: root.clone(),
                agent_project_root: root.display().to_string(),
                runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
                tab_id: "tab-1".into(),
            },
        );
    }
    // Issue #3702: empty composers receive wakes immediately; submit releases a held wake.
    #[test]
    fn pm_wake_injects_into_empty_composer_and_flushes_after_submit() {
        let temp = tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (_, mut owner, pane_id) = pm_wake_fixture(&temp);
        insert_test_pane_runtime(&mut owner, &pane_id);
        let runtime = &owner.panes[&pane_id];
        let target = super::super::owner::CloseExactRequest {
            pane_id: pane_id.clone(),
            session_id: runtime.session.as_ref().map(|s| s.id.clone()),
            incarnation: runtime.incarnation,
            identity: runtime.identity.clone(),
        };
        let pane = runtime.pane.clone();
        assert_eq!(
            owner
                .wake_pm(PmWakeRequest {
                    target: target.clone(),
                    prompt: "Scheduled supervision tick".into()
                })
                .unwrap(),
            PmWakeWrite::Injected
        );
        assert!(owner.pending_pm_wakes.is_empty());
        for worker in std::mem::take(&mut owner.input_workers) {
            worker.join().unwrap();
        }
        pane.lock().unwrap().write_input(b"draft").unwrap();
        assert_eq!(
            owner
                .wake_pm(PmWakeRequest {
                    target,
                    prompt: "Scheduled supervision tick".into()
                })
                .unwrap(),
            PmWakeWrite::Deferred
        );
        pane.lock().unwrap().write_input(b"\r").unwrap();
        owner.flush_pending_pm_wake(&pane_id);
        assert!(
            owner.pending_pm_wakes.is_empty(),
            "submit must deliver and clear the held tick"
        );
        for worker in std::mem::take(&mut owner.input_workers) {
            worker.join().unwrap();
        }
    }
    // Issues #3702 / #4274: preserve drafts, coalesce wakes, and re-read escalation subjects.
    #[test]
    fn pending_pm_wake_is_coalesced_until_composer_clear_and_rechecks_subject() {
        let temp = tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (root, mut owner, pane_id) = pm_wake_fixture(&temp);
        insert_test_pane_runtime(&mut owner, &pane_id);
        let mut subject = gwt_agent::Session::new(&root, "work/subject", gwt_agent::AgentId::Codex);
        subject.status = gwt_agent::AgentStatus::Running;
        subject.save(&owner.sessions_dir).unwrap();
        let mut entry = gwt_core::coordination::BoardEntry::new(
            gwt_core::coordination::AuthorKind::Agent,
            "Codex",
            gwt_core::coordination::BoardEntryKind::Blocked,
            "PENDING-SUBJECT",
            None,
            None,
            vec![],
            vec!["4274".into()],
        );
        entry.origin_session_id = Some(subject.id.clone());
        gwt_core::coordination::post_entry(&root, entry).unwrap();
        let runtime = &owner.panes[&pane_id];
        let target = super::super::owner::CloseExactRequest {
            pane_id: pane_id.clone(),
            session_id: runtime.session.as_ref().map(|s| s.id.clone()),
            incarnation: runtime.incarnation,
            identity: runtime.identity.clone(),
        };
        let pane = runtime.pane.clone();
        pane.lock().unwrap().write_input(b"draft").unwrap();
        assert_eq!(
            owner
                .wake_pm(PmWakeRequest {
                    target: target.clone(),
                    prompt: "wake one".into()
                })
                .unwrap(),
            PmWakeWrite::Deferred
        );
        assert_eq!(
            owner
                .wake_pm(PmWakeRequest {
                    target,
                    prompt: "wake two".into()
                })
                .unwrap(),
            PmWakeWrite::Deferred
        );
        assert_eq!(owner.pending_pm_wakes.len(), 1);
        assert!(owner.pending_pm_wakes[&pane_id]
            .delivery_prompt(&root)
            .contains("PENDING-SUBJECT"));
        assert!(owner.pending_pm_wakes[&pane_id]
            .delivery_prompt(&root)
            .starts_with("wake two"));
        subject.status = gwt_agent::AgentStatus::Stopped;
        subject.save(&owner.sessions_dir).unwrap();
        assert!(!owner.pending_pm_wakes[&pane_id]
            .delivery_prompt(&root)
            .contains("PENDING-SUBJECT"));
        pane.lock().unwrap().write_input(b"\x03").unwrap();
        owner.flush_pending_pm_wake(&pane_id);
        assert!(owner.pending_pm_wakes.is_empty());
    }
    #[test]
    fn authenticated_pm_send_reports_delivered_only_after_exact_target_hook_ack() {
        let _env_lock = env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", temp.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
        let (repo, mut runtime, pm_window_id) = pm_wake_fixture(&temp);
        insert_test_pane_runtime(&mut runtime, &pm_window_id);
        let target_window = "tab-1::other-window".to_string();
        insert_test_pane_runtime(&mut runtime, &target_window);

        let issuer = crate::agent_capability::AgentCapabilityIssuer::for_test(
            "http://127.0.0.1:43123/internal/hook-live",
            "ws://127.0.0.1:43124/ws",
            "ws://127.0.0.1:43123/internal/pane-ws",
        );
        let capability = issuer
            .issue(&repo, "pm-session-live")
            .expect("PM capability");
        let grant = issuer.grant_for_test(&capability.token).expect("PM grant");
        let operation_id = "72fc3cd4-ad49-43e3-bf3d-d791357643ae";
        let body = "verify this exact body";
        let body_sha256 = gwt::pm_registry::pm_delivery_prompt_sha256(body);
        let receipt_path = gwt::pm_registry::pm_delivery_receipts_path_for_repo_path(&repo);
        let ack_receipt_path = receipt_path.clone();
        let ack_body_sha256 = body_sha256.clone();
        let ack = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let prepared = gwt::pm_registry::load_pm_delivery_receipts(&ack_receipt_path)
                    .unwrap_or_default()
                    .iter()
                    .any(|receipt| {
                        receipt.operation_id == operation_id
                            && receipt.status == gwt::pm_registry::PmDeliveryReceiptStatus::Prepared
                    });
                if prepared {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "Prepared receipt was not committed"
                );
                thread::sleep(Duration::from_millis(100));
            }
            thread::sleep(Duration::from_millis(450));
            gwt::pm_registry::finish_pm_delivery_receipt(
                &ack_receipt_path,
                operation_id,
                "other-session",
                &ack_body_sha256,
                gwt::pm_registry::PmDeliveryReceiptStatus::Verified,
                None,
            )
            .expect("exact target hook acknowledgement");
        });
        let (responder, result, _cancellation) = AgentPmSendResponder::channel();

        assert!(runtime
            .authenticated_pm_pane_send_input_events(
                &issuer,
                "origin-client".to_string(),
                grant,
                operation_id,
                &target_window,
                &format!("{body}\r"),
                Some(responder),
            )
            .is_empty());
        let result = result.blocking_recv().expect("terminal delivery result");
        ack.join().expect("ack thread");

        assert!(matches!(
            result,
            BackendEvent::PmMessageSendResult {
                status,
                reason: None,
                ..
            } if status == "delivered"
        ));
        assert_eq!(
            gwt::pm_registry::load_pm_delivery_receipts(&receipt_path)
                .expect("delivery receipts")
                .iter()
                .filter(|receipt| receipt.operation_id == operation_id)
                .map(|receipt| receipt.status)
                .collect::<Vec<_>>(),
            vec![
                gwt::pm_registry::PmDeliveryReceiptStatus::Prepared,
                gwt::pm_registry::PmDeliveryReceiptStatus::Verified,
            ]
        );
    }

    #[test]
    fn authenticated_pm_send_reports_delivered_when_hook_ack_lands_after_submit_retries() {
        let _env_lock = env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", temp.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
        let (repo, mut runtime, pm_window_id) = pm_wake_fixture(&temp);
        insert_test_pane_runtime(&mut runtime, &pm_window_id);
        let target_window = "tab-1::other-window".to_string();
        insert_test_pane_runtime(&mut runtime, &target_window);

        let issuer = crate::agent_capability::AgentCapabilityIssuer::for_test(
            "http://127.0.0.1:43123/internal/hook-live",
            "ws://127.0.0.1:43124/ws",
            "ws://127.0.0.1:43123/internal/pane-ws",
        );
        let capability = issuer
            .issue(&repo, "pm-session-live")
            .expect("PM capability");
        let grant = issuer.grant_for_test(&capability.token).expect("PM grant");
        let operation_id = "72fc3cd4-ad49-43e3-bf3d-d791357643b6";
        let body = "acknowledged after the submit retries";
        let body_sha256 = gwt::pm_registry::pm_delivery_prompt_sha256(body);
        let receipt_path = gwt::pm_registry::pm_delivery_receipts_path_for_repo_path(&repo);
        let ack_receipt_path = receipt_path.clone();
        let ack_body_sha256 = body_sha256.clone();
        let ack = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let prepared = gwt::pm_registry::load_pm_delivery_receipts(&ack_receipt_path)
                    .unwrap_or_default()
                    .iter()
                    .any(|receipt| {
                        receipt.operation_id == operation_id
                            && receipt.status == gwt::pm_registry::PmDeliveryReceiptStatus::Prepared
                    });
                if prepared {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "Prepared receipt was not committed"
                );
                thread::sleep(Duration::from_millis(100));
            }
            // Past the two-attempt submit budget (2 x PANE_SUBMIT_SETTLE), still
            // well inside the operation deadline: exactly the observed incident.
            thread::sleep(Duration::from_millis(1_500));
            gwt::pm_registry::finish_pm_delivery_receipt(
                &ack_receipt_path,
                operation_id,
                "other-session",
                &ack_body_sha256,
                gwt::pm_registry::PmDeliveryReceiptStatus::Verified,
                None,
            )
            .expect("late target hook acknowledgement");
        });
        // Long enough for the late acknowledgement, short enough that the test
        // does not sit on the production acceptance window.
        let (responder, result, _cancellation) =
            AgentPmSendResponder::channel_with_acceptance_window(Duration::from_secs(3));

        assert!(runtime
            .authenticated_pm_pane_send_input_events(
                &issuer,
                "origin-client".to_string(),
                grant,
                operation_id,
                &target_window,
                &format!("{body}\r"),
                Some(responder),
            )
            .is_empty());
        let result = result.blocking_recv().expect("terminal delivery result");
        ack.join().expect("ack thread");

        assert!(
        matches!(
            &result,
            BackendEvent::PmMessageSendResult {
                status,
                reason: None,
                ..
            } if status == "delivered"
        ),
        "a delivery acknowledged inside the operation deadline is delivered, not failed: {result:?}"
    );
        assert_eq!(
            gwt::pm_registry::load_pm_delivery_receipts(&receipt_path)
                .expect("delivery receipts")
                .iter()
                .filter(|receipt| receipt.operation_id == operation_id)
                .map(|receipt| receipt.status)
                .collect::<Vec<_>>(),
            vec![
                gwt::pm_registry::PmDeliveryReceiptStatus::Prepared,
                gwt::pm_registry::PmDeliveryReceiptStatus::Verified,
            ],
            "the durable log must agree with the reported outcome"
        );
    }

    #[test]
    fn authenticated_pm_send_reports_unverified_without_target_hook_ack() {
        let _env_lock = env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", temp.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
        let (repo, mut runtime, pm_window_id) = pm_wake_fixture(&temp);
        insert_test_pane_runtime(&mut runtime, &pm_window_id);
        let target_window = "tab-1::other-window".to_string();
        insert_test_pane_runtime(&mut runtime, &target_window);
        let issuer = crate::agent_capability::AgentCapabilityIssuer::for_test(
            "http://127.0.0.1:43123/internal/hook-live",
            "ws://127.0.0.1:43124/ws",
            "ws://127.0.0.1:43123/internal/pane-ws",
        );
        let capability = issuer
            .issue(&repo, "pm-session-live")
            .expect("PM capability");
        let grant = issuer.grant_for_test(&capability.token).expect("PM grant");
        let operation_id = "72fc3cd4-ad49-43e3-bf3d-d791357643af";
        let receipt_path = gwt::pm_registry::pm_delivery_receipts_path_for_repo_path(&repo);
        // This delivery waits out its whole acceptance window; keep that window the
        // test's own rather than the production one.
        let (responder, result, _cancellation) =
            AgentPmSendResponder::channel_with_acceptance_window(Duration::from_secs(3));

        assert!(runtime
            .authenticated_pm_pane_send_input_events(
                &issuer,
                "origin-client".to_string(),
                grant,
                operation_id,
                &target_window,
                "unacknowledged body\r",
                Some(responder),
            )
            .is_empty());
        let result = result.blocking_recv().expect("terminal delivery result");

        assert!(
            matches!(
                &result,
                BackendEvent::PmMessageSendResult {
                    status,
                    reason: Some(reason),
                    ..
                } if status == "unverified"
                    && reason.contains("not acknowledged")
                    && reason.contains("do not retry")
                    && !reason.contains("staged")
            ),
            "an unacknowledged submit is its own outcome and was never staged: {result:?}"
        );
        assert!(gwt::pm_registry::load_pm_delivery_receipts(&receipt_path)
            .expect("delivery receipts")
            .iter()
            .any(|receipt| {
                receipt.operation_id == operation_id
                    && receipt.status == gwt::pm_registry::PmDeliveryReceiptStatus::Ambiguous
            }));
    }

    #[test]
    fn authenticated_pm_send_replays_verified_receipt_without_a_live_target() {
        let _env_lock = env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", temp.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
        let (repo, mut runtime, pm_window_id) = pm_wake_fixture(&temp);
        insert_test_pane_runtime(&mut runtime, &pm_window_id);
        let target_window = "tab-1::other-window";
        let operation_id = "72fc3cd4-ad49-43e3-bf3d-d791357643b2";
        let body = "already verified body";
        let body_sha256 = gwt::pm_registry::pm_delivery_prompt_sha256(body);
        let receipt_path = gwt::pm_registry::pm_delivery_receipts_path_for_repo_path(&repo);
        let prepared = gwt::pm_registry::PmDeliveryReceipt {
            operation_id: operation_id.to_string(),
            recorded_at: "2026-08-13T00:00:00Z".to_string(),
            status: gwt::pm_registry::PmDeliveryReceiptStatus::Prepared,
            principal_session_id: "pm-session-live".to_string(),
            target_window_id: target_window.to_string(),
            target_session_id: "other-session".to_string(),
            body_sha256: body_sha256.clone(),
            reason: None,
        };
        gwt::pm_registry::prepare_pm_delivery_receipt(&receipt_path, &prepared)
            .expect("prepare delivered operation");
        gwt::pm_registry::finish_pm_delivery_receipt(
            &receipt_path,
            operation_id,
            "other-session",
            &body_sha256,
            gwt::pm_registry::PmDeliveryReceiptStatus::Verified,
            None,
        )
        .expect("verify delivered operation");
        runtime.active_agent_sessions.remove(target_window);
        runtime.teardown_owned_pane(target_window).unwrap();

        let issuer = crate::agent_capability::AgentCapabilityIssuer::for_test(
            "http://127.0.0.1:43123/internal/hook-live",
            "ws://127.0.0.1:43124/ws",
            "ws://127.0.0.1:43123/internal/pane-ws",
        );
        let capability = issuer
            .issue(&repo, "pm-session-live")
            .expect("PM capability");
        let grant = issuer.grant_for_test(&capability.token).expect("PM grant");
        let (responder, result, _cancellation) = AgentPmSendResponder::channel();

        assert!(runtime
            .authenticated_pm_pane_send_input_events(
                &issuer,
                "reconnected-origin".to_string(),
                grant,
                operation_id,
                target_window,
                &format!("{body}\r"),
                Some(responder),
            )
            .is_empty());
        assert!(matches!(
            result.blocking_recv().expect("replayed result"),
            BackendEvent::PmMessageSendResult {
                status,
                reason: None,
                ..
            } if status == "delivered"
        ));
        assert_eq!(
            gwt::pm_registry::load_pm_delivery_receipts(&receipt_path)
                .expect("delivery receipts")
                .iter()
                .filter(|receipt| receipt.operation_id == operation_id)
                .count(),
            2,
            "a response-loss replay must not append or re-inject a Verified operation"
        );
    }

    #[test]
    fn concurrent_same_operation_waiters_share_one_prepared_delivery() {
        let _env_lock = env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", temp.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
        let (repo, mut runtime, pm_window_id) = pm_wake_fixture(&temp);
        for window_id in [pm_window_id.as_str(), "tab-1::other-window"] {
            insert_test_pane_runtime(&mut runtime, window_id);
        }
        let issuer = crate::agent_capability::AgentCapabilityIssuer::for_test(
            "http://127.0.0.1:43123/internal/hook-live",
            "ws://127.0.0.1:43124/ws",
            "ws://127.0.0.1:43123/internal/pane-ws",
        );
        let capability = issuer
            .issue(&repo, "pm-session-live")
            .expect("PM capability");
        let grant = issuer.grant_for_test(&capability.token).expect("PM grant");
        let operation_id = "72fc3cd4-ad49-43e3-bf3d-d791357643b3";
        let body = "one prepared delivery";
        let body_sha256 = gwt::pm_registry::pm_delivery_prompt_sha256(body);
        let receipt_path = gwt::pm_registry::pm_delivery_receipts_path_for_repo_path(&repo);
        let (first_responder, first_result, _first_cancellation) = AgentPmSendResponder::channel();
        assert!(runtime
            .authenticated_pm_pane_send_input_events(
                &issuer,
                "first-origin".to_string(),
                grant.clone(),
                operation_id,
                "tab-1::other-window",
                &format!("{body}\r"),
                Some(first_responder),
            )
            .is_empty());
        let deadline = Instant::now() + Duration::from_secs(2);
        while !gwt::pm_registry::load_pm_delivery_receipts(&receipt_path)
            .unwrap_or_default()
            .iter()
            .any(|receipt| {
                receipt.operation_id == operation_id
                    && receipt.status == gwt::pm_registry::PmDeliveryReceiptStatus::Prepared
            })
        {
            assert!(
                Instant::now() < deadline,
                "Prepared receipt was not committed"
            );
            thread::sleep(Duration::from_millis(100));
        }
        let (replay_responder, replay_result, _replay_cancellation) =
            AgentPmSendResponder::channel();
        assert!(runtime
            .authenticated_pm_pane_send_input_events(
                &issuer,
                "replay-origin".to_string(),
                grant,
                operation_id,
                "tab-1::other-window",
                &format!("{body}\r"),
                Some(replay_responder),
            )
            .is_empty());
        thread::sleep(Duration::from_millis(450));
        gwt::pm_registry::finish_pm_delivery_receipt(
            &receipt_path,
            operation_id,
            "other-session",
            &body_sha256,
            gwt::pm_registry::PmDeliveryReceiptStatus::Verified,
            None,
        )
        .expect("exact target acknowledgement");

        for result in [first_result, replay_result] {
            assert!(matches!(
                result.blocking_recv().expect("terminal result"),
                BackendEvent::PmMessageSendResult { status, .. } if status == "delivered"
            ));
        }
        let receipts = gwt::pm_registry::load_pm_delivery_receipts(&receipt_path)
            .expect("delivery receipts")
            .into_iter()
            .filter(|receipt| receipt.operation_id == operation_id)
            .collect::<Vec<_>>();
        assert_eq!(
        receipts
            .iter()
            .filter(|receipt| receipt.status == gwt::pm_registry::PmDeliveryReceiptStatus::Prepared)
            .count(),
        1,
        "same-operation replay must join the durable Prepared operation instead of starting a second body"
    );
        assert_eq!(
            receipts.last().map(|receipt| receipt.status),
            Some(gwt::pm_registry::PmDeliveryReceiptStatus::Verified)
        );
    }

    #[test]
    fn authenticated_pm_send_refuses_foreign_project_without_a_durable_receipt() {
        let _env_lock = env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", temp.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
        let (repo, mut runtime, pm_window_id) = pm_wake_fixture(&temp);
        insert_test_pane_runtime(&mut runtime, &pm_window_id);

        // The foreign owner has its own pane registry; its identifier is never
        // installed into this project's authority map.
        let foreign_window_id = "tab-foreign::agent-foreign";
        let issuer = crate::agent_capability::AgentCapabilityIssuer::for_test(
            "http://127.0.0.1:43123/internal/hook-live",
            "ws://127.0.0.1:43124/ws",
            "ws://127.0.0.1:43123/internal/pane-ws",
        );
        let capability = issuer
            .issue(&repo, "pm-session-live")
            .expect("PM capability");
        let grant = issuer.grant_for_test(&capability.token).expect("PM grant");
        let oversized_operation_id = "72fc3cd4-ad49-43e3-bf3d-d791357643b1";
        let (oversized_responder, oversized_result, _oversized_cancellation) =
            AgentPmSendResponder::channel();
        assert!(runtime
            .authenticated_pm_pane_send_input_events(
                &issuer,
                "origin-client".to_string(),
                grant.clone(),
                oversized_operation_id,
                "tab-1::other-window",
                &format!("{}\r", "x".repeat(16 * 1024 + 1)),
                Some(oversized_responder),
            )
            .is_empty());
        assert!(matches!(
            oversized_result
                .blocking_recv()
                .expect("oversized terminal refusal"),
            BackendEvent::PmMessageSendResult {
                status,
                reason: Some(reason),
                ..
            } if status == "failed" && reason.contains("byte limit")
        ));
        let operation_id = "72fc3cd4-ad49-43e3-bf3d-d791357643b0";
        let (responder, result, _cancellation) = AgentPmSendResponder::channel();

        assert!(runtime
            .authenticated_pm_pane_send_input_events(
                &issuer,
                "origin-client".to_string(),
                grant,
                operation_id,
                foreign_window_id,
                "must not cross projects\r",
                Some(responder),
            )
            .is_empty());
        assert!(matches!(
            result.blocking_recv().expect("terminal refusal"),
            BackendEvent::PmMessageSendResult {
                status,
                reason: Some(reason),
                ..
            } if status == "failed" && reason.contains("not an authorized live agent pane")
        ));
        assert!(
            gwt::pm_registry::load_pm_delivery_receipts(
                &gwt::pm_registry::pm_delivery_receipts_path_for_repo_path(&repo),
            )
            .expect("delivery receipts")
            .iter()
            .all(|receipt| receipt.operation_id != operation_id),
            "a cross-project refusal must not consume durable receipt storage"
        );
    }
}
