//! Account changes belong to the owner of the exact PTY incarnation.

use super::{CloseCause, OwnerCommand, OwnerEvent, OwnerState, WindowProcessStatus, WindowRuntime};
use crate::account_switch::PoolSwitchAttempt;
use crate::execution_environments::{companies, Account};
use gwt_agent::{AccountSwitchReason, Session, SessionLaunchOrigin};
use gwt_core::timestamp::UtcTimestamp;
use std::time::Instant;
use tokio::sync::oneshot;

pub(crate) struct InputCapture {
    pub id: String,
    pub incarnation: u64,
    pub bytes: Vec<u8>,
    pub typed: bool,
    pub started: Instant,
    /// The agent may have it, even if the write failed. What only stands in the
    /// input line does not count: gwt takes that away before it types again.
    pub began: bool,
}

/// Words that met a menu on usage credits, of which nothing was typed. A limit
/// opens that menu a moment before the tool tells of the limit.
pub(super) struct WordsAtAMenu {
    input: InputCapture,
    reply: oneshot::Sender<super::super::events::OwnerReply>,
    refused: String,
    until: Instant,
}

/// How long such words wait for the limit to be told.
const LIMIT_IS_TOLD_WITHIN: std::time::Duration = std::time::Duration::from_secs(3);

/// What an agent that was moved for its limit goes on with.
const GO_ON: &str = "Please continue the work.\r";
const REPLAY_IN_DOUBT: &str = "After the usage limit, gwt could not finish typing what the agent \
    was to go on with, so the agent may not have it. Look at its window, and send it again if it is \
    not there.";
const REPLAY_WAITS: &str = "What you sent at the usage limit still waits: the agent on the next \
    account is not free for it yet. gwt gives it to the agent as soon as it is.";
/// How soon a replay that did not reach the terminal is tried again. Another
/// input, such as a wake that gwt prepares, holds it for a moment.
const REPLAY_RETRY: std::time::Duration = std::time::Duration::from_secs(1);
/// How long a replay waits for the turn of the words that a new conversation of
/// the Project Manager starts with, where no hook tells of that turn.
const START_TURN_WAIT: std::time::Duration = std::time::Duration::from_secs(60);
/// When the person is told that what they asked still waits.
const REPLAY_NOTICE: std::time::Duration = std::time::Duration::from_secs(60);

/// Who wrote an input.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum InputBy {
    /// A person, or their answer that gwt passes on, as one text.
    Text,
    /// Keys in the terminal itself.
    Keys,
    /// gwt, to wake the Project Manager.
    Wake,
    /// gwt, which gives the agent on the next account what a person asked before.
    Replay,
}

/// The turn of the words that gwt starts a new conversation with.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum StartTurn {
    #[default]
    NoWords,
    /// No hook told of it yet. A replay typed before it would begin the turn, and
    /// the words after it would make that turn one of gwt.
    ToCome,
    /// It is under way, or over. An agent that has the conversation before it
    /// sees there what was asked, and would answer that once in this turn and
    /// once more after it: the replay is not kept back until its end.
    Heard,
}

#[derive(Default)]
pub(super) struct AccountSwitchState {
    attempts: PoolSwitchAttempt,
    request: Option<SwitchRequest>,
    retired: Option<RetiredAccountPane>,
    /// The long tasks that the agents before this one were started with. The
    /// next one is told only the name of the file, so it stays until that agent
    /// has ended.
    task_files: Vec<std::sync::Arc<tempfile::TempPath>>,
    replay: Option<String>,
    /// gwt wrote the replay, to wake the Project Manager.
    replay_wakes: bool,
    /// A wake was thrown away for a question, so the PM never saw what it was for.
    wake_made_room: bool,
    /// What the person asked last, where the replay holds more than one question.
    replay_ends_with: Option<String>,
    replay_incarnation: Option<u64>,
    /// The replay on its way to the terminal, until the write has ended, and
    /// whether it is a wake.
    replay_sent: Option<(u64, String, bool)>,
    /// A replay that did not get there waits until then.
    replay_due: Option<Instant>,
    start_turn: StartTurn,
    start_turn_until: Option<Instant>,
    /// When the person is told that the replay still waits.
    replay_notice_at: Option<Instant>,
    input: SubmittedInput,
    turn_completed_at: Option<Instant>,
    input_writes: usize,
    next_check: Option<UtcTimestamp>,
    waiting_window: Option<crate::SchedulerWindowObservation>,
    /// The scheduler's launch that the stopped pane belonged to. The pane of
    /// the next account carries it on, and a limit on every account ends it.
    scheduled: Option<crate::project_runtime::monitor::MonitorLaunch>,
}

impl AccountSwitchState {
    pub(super) fn drop_task_files(&mut self) {
        self.task_files.clear();
    }

    fn record_input(&mut self, incarnation: u64, bytes: &[u8], by: InputBy, started: Instant) {
        if self
            .turn_completed_at
            .is_some_and(|completed| started <= completed)
        {
            return;
        }
        // A person at the terminal goes on by hand. Nothing else takes the place
        // of what a person asked before the limit.
        if self.replay_incarnation == Some(incarnation)
            && (by == InputBy::Keys || self.replay.as_deref() == Some(GO_ON))
        {
            self.replay = None;
            self.replay_incarnation = None;
        }
        let refused = self
            .request
            .as_ref()
            .is_some_and(|request| request.reason == AccountSwitchReason::RateLimit);
        let was_behind = self.input.behind;
        let before = (!self.input.by_gwt && !refused)
            .then(|| self.input.submitted.clone())
            .flatten();
        let mut submits = false;
        if by != InputBy::Keys {
            if let Ok(text) = std::str::from_utf8(bytes) {
                let (body, submit) = super::super::agent_dispatch::split_pane_submit(text);
                submits = submit.is_some() && !body.trim().is_empty();
                // A turn that is refused may hold a question and, right after
                // it, a wake: the question is what has to be asked again.
                if by == InputBy::Wake && !self.input.by_gwt && self.input.submitted.is_some() {
                    submits = false;
                }
                if submits {
                    // What the person asked the new agent while the replay
                    // waited was typed first, and no turn of its own is over.
                    let asked = self.input.submitted.take().filter(|asked| {
                        by == InputBy::Replay
                            && !self.input.by_gwt
                            && body != GO_ON.trim_end()
                            && !body.ends_with(asked.as_str())
                    });
                    self.input.submitted = Some(match asked {
                        Some(asked) => format!("{body}\n\n{asked}"),
                        None => body.into(),
                    });
                }
            }
        } else {
            submits = self.input.observe(bytes);
        }
        if submits {
            self.input.by_gwt = by == InputBy::Wake;
            // The turn of the first words runs too, where no hook told of it yet.
            self.input.behind =
                by != InputBy::Wake && (self.input.turn_runs || self.start_turn_may_run(started));
            if self.input.behind && matches!(by, InputBy::Text | InputBy::Keys) {
                if was_behind {
                    // Nobody read it, so it is still to come with this one.
                    self.input.submitted = in_order(before, self.input.submitted.take());
                } else {
                    self.input.answering = before;
                }
            }
        }
        self.input.wake_is_open |= by == InputBy::Wake;
        if refused {
            if self.replay.is_none() {
                self.replay = self.input.submitted.clone();
                self.replay_wakes = self.input.by_gwt;
                self.replay_ends_with = None;
            } else if submits && by == InputBy::Replay {
                // Refused as it was typed, it already holds what stands behind.
                if self.replay.as_deref() != Some(GO_ON) {
                    self.replay = self.input.submitted.clone();
                    self.replay_wakes = false;
                    self.replay_ends_with = None;
                }
            } else if submits {
                self.hold_what_was_asked_next();
            }
        }
    }

    /// The PM was told of some of its work once, and still has to look.
    fn look_again(&mut self, root: &std::path::Path) {
        if std::mem::take(&mut self.wake_made_room) {
            crate::pm_quiet::missed(root);
        }
    }

    /// The person asked more while what they asked before still waits. Both go
    /// to the next account, in their order. A wake makes room: behind its words
    /// the question would read as one of gwt. gwt wakes it again, once
    /// `wake_made_room` was told of.
    fn hold_what_was_asked_next(&mut self) {
        let (Some(waits), Some(next)) = (self.replay.as_mut(), self.input.submitted.as_deref())
        else {
            return;
        };
        if self.replay_wakes && !self.input.by_gwt {
            *waits = next.into();
            self.wake_made_room = true;
            self.replay_wakes = false;
            self.replay_ends_with = None;
            return;
        }
        let before = waits.trim_end();
        let last = (self.replay_ends_with.as_deref())
            .filter(|last| before.ends_with(last))
            .unwrap_or(before);
        if self.input.by_gwt || waits == GO_ON || last == next.trim_end() {
            return;
        }
        *waits = format!("{before}\n\n{next}");
        self.replay_ends_with = Some(next.trim_end().into());
    }

    /// Where no hook tells of that turn, it is not waited for for ever.
    fn start_turn_may_run(&self, now: Instant) -> bool {
        self.start_turn == StartTurn::ToCome && self.start_turn_until.is_some_and(|end| now < end)
    }

    /// The limit was told while `text` was still on its way, and what waits now
    /// may be only the end of it. Nothing of a person is left out, or asked twice.
    fn goes_before_what_waits(&mut self, text: String, wakes: bool) {
        let Some(waits) = self.replay.take() else {
            return;
        };
        let is_question = |text: &str, wakes: bool| !wakes && text.trim_end() != GO_ON.trim_end();
        self.replay = match (
            is_question(&text, wakes),
            is_question(&waits, self.replay_wakes),
        ) {
            (true, true) if waits.starts_with(&format!("{}\n\n", text.trim_end())) => Some(waits),
            (true, true) => {
                self.replay_ends_with = None;
                in_order(Some(text), Some(waits))
            }
            (true, false) => {
                self.wake_made_room |= std::mem::take(&mut self.replay_wakes);
                self.replay_ends_with = None;
                Some(text)
            }
            (false, _) => {
                self.wake_made_room |= wakes && !self.replay_wakes;
                Some(waits)
            }
        };
    }

    fn start_turn_was_heard(&mut self) {
        if self.start_turn == StartTurn::ToCome {
            self.start_turn = StartTurn::Heard;
            self.replay_due = None;
        }
    }

    /// Whether an agent of this status is given the replay.
    fn replays_to(&self, status: WindowProcessStatus) -> bool {
        status == WindowProcessStatus::Idle
            || (status == WindowProcessStatus::Running && self.start_turn == StartTurn::Heard)
    }

    fn mark_turn_completed(&mut self, completed: Instant) {
        // Typed while another turn went on and not read in it, it is the turn
        // that comes next. That one may begin without a word.
        self.input.answering = None;
        self.input.turn_runs = std::mem::take(&mut self.input.behind);
        if self.input.turn_runs {
            return;
        }
        self.turn_completed_at = Some(completed);
        // One typed right behind a question has a turn after that of the question.
        self.input.wake_is_open &= self.input.submitted.take().is_some() && !self.input.by_gwt;
    }

    /// Claude Code tells of a prompt when it is typed, also behind a turn that
    /// runs, so this says nothing on whose turn it is.
    fn prompt_was_heard(&mut self) {
        self.input.turn_runs = true;
    }

    /// What was typed meanwhile is read after a tool, in the same turn.
    fn tool_ended(&mut self) {
        self.input.behind = false;
        self.input.all_of_one_turn();
    }

    /// The person cut the turn off, and what was asked in it with it.
    fn forget_what_was_cut_off(&mut self) {
        self.input.answering = None;
        self.input.turn_runs = std::mem::take(&mut self.input.behind);
        if self.request.is_none() && !self.input.turn_runs {
            self.input.submitted = None;
        }
    }

    fn take_replay(&mut self, incarnation: u64) -> Option<String> {
        if self.replay_incarnation != Some(incarnation) {
            return None;
        }
        self.replay_incarnation = None;
        self.replay.take()
    }

    /// The write of a replay ended. One the agent got nothing of is given again,
    /// and any other is not, so that it never comes twice. Returns whose words
    /// they were, where it was the replay's.
    fn end_replay(
        &mut self,
        incarnation: u64,
        bytes: &[u8],
        began: bool,
        now: Instant,
    ) -> Option<InputBy> {
        let (_, text, wakes) = self
            .replay_sent
            .take_if(|(sent_to, text, _)| *sent_to == incarnation && text.as_bytes() == bytes)?;
        if !began {
            if self.replay.is_none() {
                self.replay = Some(text);
                self.replay_wakes = wakes;
                self.replay_incarnation = Some(incarnation);
                self.replay_due = Some(now + REPLAY_RETRY);
            } else {
                self.goes_before_what_waits(text, wakes);
            }
        }
        Some(if wakes {
            InputBy::Wake
        } else {
            InputBy::Replay
        })
    }
}

pub(crate) struct AccountPoolProbe {
    asked_for: AccountSwitchReason,
    signed_in: Vec<String>,
    /// The model of the conversation, when an account was left out for it.
    missing_model: Option<String>,
    other_environments: Vec<String>,
    /// Another tool of the project can start the Issue of the pane now.
    other_tool_is_free: bool,
    /// The task was stopped while its pane waited for an account.
    task_is_over: bool,
}

/// A pane without an account looks again this often. Signing in, or another
/// tool freeing an account, reaches it no other way.
const ACCOUNT_RECHECK: time::Duration = time::Duration::minutes(5);
/// The account list is saved by another gwt process while this one reads it.
const ACCOUNT_READ_RETRY: time::Duration = time::Duration::minutes(1);

const LIMIT_DETAIL: &str = "Agent requires provider recovery";

/// The account a person asked for, or without one the first other account.
fn asked_for_by_hand<'a>(
    mut signed_in: impl Iterator<Item = &'a str>,
    current: &str,
    chosen: Option<&str>,
) -> Option<&'a str> {
    signed_in.find(|account| *account != current && chosen.is_none_or(|chosen| *account == chosen))
}

fn next_account_check(reset: Option<UtcTimestamp>, now: UtcTimestamp) -> UtcTimestamp {
    let recheck = now + ACCOUNT_RECHECK;
    reset.map_or(recheck, |reset| reset.min(recheck))
}

struct SwitchRequest {
    incarnation: u64,
    account_id: String,
    reason: AccountSwitchReason,
    account_deleted: bool,
    selected: Option<String>,
    probing: bool,
    /// The account list could not be read; said once, tried again quietly.
    read_failed: bool,
    /// The refusal itself, for the scheduler when no account is left.
    refusal: Option<crate::SchedulerFailure>,
    /// The tool has no second account, so only another tool can go on.
    no_other_account: bool,
    /// The account the person chose. A limit that comes first keeps it.
    chosen: Option<String>,
}

struct RetiredAccountPane {
    source: Session,
    cols: u16,
    rows: u16,
}

/// Plain composer input is kept only in memory. Editing/navigation for which we
/// cannot reconstruct the provider's composer invalidates automatic replay.
#[derive(Default)]
struct SubmittedInput {
    draft: Vec<u8>,
    ambiguous: bool,
    submitted: Option<String>,
    /// What the person asked in the turn that runs, while what was submitted
    /// waits behind it.
    answering: Option<String>,
    /// gwt wrote what was submitted, to wake the Project Manager.
    by_gwt: bool,
    /// The person submitted it while another turn went on, and no tool of that
    /// turn has ended since.
    behind: bool,
    /// As far as the tool tells. One that never does is taken to rest.
    turn_runs: bool,
    /// A wake was typed, and its turn may not be over.
    wake_is_open: bool,
    pasting: bool,
}

/// What was asked first and what was asked next, without saying the same twice.
fn in_order(first: Option<String>, next: Option<String>) -> Option<String> {
    let (Some(first), Some(next)) = (first.as_ref(), next.as_ref()) else {
        return first.or(next);
    };
    if first.trim_end().ends_with(next.trim_end()) {
        return Some(first.clone());
    }
    Some(format!("{}\n\n{next}", first.trim_end()))
}

impl SubmittedInput {
    /// The turn that runs and what waits behind it are over, or refused, together.
    fn all_of_one_turn(&mut self) {
        if self.answering.is_some() {
            self.submitted = in_order(self.answering.take(), self.submitted.take());
        }
    }

    /// Whether something was submitted: Enter alone is no question.
    fn observe(&mut self, mut bytes: &[u8]) -> bool {
        let mut submits = false;
        while !bytes.is_empty() {
            let marker = if self.pasting {
                b"\x1b[201~"
            } else {
                b"\x1b[200~"
            };
            if let Some(tail) = bytes.strip_prefix(marker) {
                self.pasting = !self.pasting;
                bytes = tail;
                continue;
            }
            let byte = bytes[0];
            bytes = &bytes[1..];
            if self.pasting && matches!(byte, b'\r' | b'\n' | b'\t') && self.draft.len() < 64 * 1024
            {
                self.draft.push(byte);
                continue;
            }
            match byte {
                b'\r' | b'\n' => {
                    if self.ambiguous || !self.draft.is_empty() {
                        submits = true;
                        self.submitted = (!self.ambiguous)
                            .then(|| String::from_utf8(std::mem::take(&mut self.draft)).ok())
                            .flatten()
                            .filter(|text| !text.trim().is_empty());
                    }
                    self.draft.clear();
                    self.ambiguous = false;
                }
                0x03 | 0x15 => {
                    self.draft.clear();
                    self.ambiguous = false;
                    self.pasting = false;
                }
                0x20..=0x7e | 0x80..=0xff if self.draft.len() < 64 * 1024 => {
                    self.draft.push(byte);
                }
                _ => self.ambiguous = true,
            }
        }
        submits
    }
}

impl OwnerState {
    pub(super) fn request_account_switch(
        &mut self,
        id: &str,
        incarnation: u64,
        deleted: Option<&str>,
        chosen: Option<String>,
    ) -> Result<(), String> {
        let runtime = self.exact(id, incarnation)?;
        let agent = runtime
            .agent
            .as_ref()
            .ok_or("This pane has no execution account.")?;
        let account = agent
            .snapshot
            .execution_account
            .as_ref()
            .ok_or("This pane has no execution account.")?;
        if deleted.is_some_and(|deleted| deleted != account.account_id) {
            return Err("The account used by the pane has changed.".into());
        }
        let account_id = account.account_id.clone();
        let state = self.account_switches.entry(id.into()).or_default();
        if let Some(request) = &mut state.request {
            request.account_deleted |= deleted.is_some();
            if request.selected.is_none() {
                request.chosen = chosen.or(request.chosen.take());
            }
        } else {
            state.request = Some(SwitchRequest {
                incarnation,
                account_id,
                reason: AccountSwitchReason::Manual,
                account_deleted: deleted.is_some(),
                selected: None,
                probing: false,
                read_failed: false,
                refusal: None,
                no_other_account: false,
                chosen,
            });
            state.next_check = None;
            state.replay = None;
            state.replay_incarnation = None;
        }
        Ok(())
    }

    pub(super) fn request_quota_account_switch(
        &mut self,
        id: &str,
        failure: &crate::SchedulerFailure,
        now: UtcTimestamp,
    ) -> bool {
        let crate::SchedulerFailure::ProviderUsageLimit { resets_at, .. } = failure else {
            return false;
        };
        let Some(runtime) = self.runtimes.get(id) else {
            return false;
        };
        let incarnation = runtime.incarnation;
        let Some(agent) = runtime.agent.as_ref() else {
            return false;
        };
        let account = agent.snapshot.execution_account.as_ref();
        // A model on the user's own computer has no plan to use up.
        let company = companies::company_of_session(&agent.snapshot);
        if account.is_some_and(|account| account.is_model_server()) && company.is_none() {
            return false;
        }
        let tool = company.map_or(agent.active.agent_id.as_str(), |company| company.tool());
        let account_id = account.map(|account| account.account_id.clone());
        // A seat that a restart of gwt opened again has no launch to report to.
        let works_on_a_task = agent.feedback.is_some()
            || (agent.snapshot.launch_route == gwt_agent::LaunchRoute::Autonomous
                && agent.snapshot.linked_issue_number.is_some());
        if self.account_switches.get(id).is_some_and(|state| {
            state.request.as_ref().is_some_and(|request| {
                request.incarnation == runtime.incarnation
                    && request.reason == AccountSwitchReason::RateLimit
            })
        }) {
            return true;
        }
        let Ok(store) = crate::execution_environments::load_for_project(&self.root) else {
            return false;
        };
        // One that waits for the person's yes takes no work over. While its tool
        // still has to say what its file is, the look at the accounts decides:
        // it asks first.
        let waiting = store.accounts_that_wait_for_a_yes();
        let may_take = |account: &Account| {
            !waiting.contains(&account.id) || crate::account_homes::claude_file_is_unasked(account)
        };
        let no_other_account = account_id.as_ref().is_none_or(|current| {
            !store
                .accounts
                .iter()
                .any(|account| account.tool == tool && account.id != *current && may_take(account))
        });
        // Only the scheduler can go on with another tool, and an exited pane
        // reaches it with its end.
        if no_other_account
            && (self.monitor_launch(id).is_none()
                || matches!(
                    runtime.pty_status,
                    WindowProcessStatus::Error | WindowProcessStatus::Stopped
                ))
        {
            return false;
        }
        let account_id = account_id.unwrap_or_default();
        let state = self.account_switches.entry(id.into()).or_default();
        let resets_at = resets_at
            .as_deref()
            .and_then(UtcTimestamp::parse_rfc3339)
            .filter(|reset| *reset > now);
        state.attempts.record_limit(&account_id, resets_at, now);
        // The limit replaces a request that waited because its account is gone.
        let account_deleted = state
            .request
            .as_ref()
            .is_some_and(|request| request.incarnation == incarnation && request.account_deleted);
        // Who chose an account shortly before the limit still goes there.
        let chosen = (state.request.take())
            .filter(|request| request.incarnation == incarnation)
            .and_then(|request| request.chosen);
        state.request = Some(SwitchRequest {
            incarnation,
            account_id,
            reason: AccountSwitchReason::RateLimit,
            account_deleted,
            selected: None,
            probing: false,
            read_failed: false,
            refusal: Some(failure.clone()),
            no_other_account,
            chosen,
        });
        state.next_check = None;
        state.replay_incarnation = None;
        state.input.all_of_one_turn();
        if state.replay.is_none() {
            state.replay_wakes = !works_on_a_task && state.input.by_gwt;
            state.replay = if works_on_a_task {
                Some(GO_ON.into())
            } else {
                state.input.submitted.clone()
            };
        } else {
            state.hold_what_was_asked_next();
        }
        // The question that goes on was typed beside a wake.
        state.wake_made_room |=
            std::mem::take(&mut state.input.wake_is_open) && !state.replay_wakes;
        state.look_again(&self.root);
        self.settle_words_at_a_menu(Instant::now());
        true
    }

    pub(super) fn remember_account_input(
        &mut self,
        id: &str,
        incarnation: u64,
        bytes: &[u8],
        by: InputBy,
        started: Instant,
    ) {
        // The pointer over a pane or its focus changing is nobody's input.
        if by == InputBy::Keys && gwt_terminal::pty::is_terminal_report(bytes) {
            return;
        }
        let live_account = self.runtimes.get(id).is_some_and(|runtime| {
            runtime.incarnation == incarnation
                && runtime
                    .agent
                    .as_ref()
                    .is_some_and(|agent| agent.snapshot.execution_account.is_some())
        });
        let retiring_account = self.is_account_switch_waiting(id)
            && self.account_switches.get(id).is_some_and(|state| {
                state
                    .request
                    .as_ref()
                    .is_some_and(|request| request.incarnation == incarnation)
            });
        if !live_account && !retiring_account {
            return;
        }
        let state = self.account_switches.entry(id.into()).or_default();
        state.record_input(incarnation, bytes, by, started);
        state.look_again(&self.root);
    }

    /// The write of an input ended, whoever asked for it.
    pub(super) fn account_input_written(&mut self, input: InputCapture, written: bool) {
        let replay = self.account_switches.get_mut(&input.id).and_then(|state| {
            state.end_replay(
                input.incarnation,
                &input.bytes,
                written || input.began,
                Instant::now(),
            )
        });
        if let Some(state) = self.account_switches.get_mut(&input.id) {
            state.look_again(&self.root);
        }
        if replay.is_some() && !written && input.began {
            self.account_switch_notice(&input.id, REPLAY_IN_DOUBT);
        }
        if written {
            let by = replay.unwrap_or(if input.typed {
                InputBy::Text
            } else {
                InputBy::Keys
            });
            self.remember_account_input(
                &input.id,
                input.incarnation,
                &input.bytes,
                by,
                input.started,
            );
        }
        self.account_input_finished(&input.id);
    }

    /// Whether this pane is left for its limit, now or once an account is free.
    fn goes_on_after_its_limit(&self, id: &str, incarnation: u64) -> bool {
        self.account_switches
            .get(id)
            .and_then(|state| state.request.as_ref())
            .is_some_and(|request| {
                request.incarnation == incarnation
                    && request.reason == AccountSwitchReason::RateLimit
                    && !request.no_other_account
            })
    }

    /// Keep what a person sent into the menu that a limit opens. An agent that
    /// goes on with another account gets it there. Any other menu is theirs to
    /// answer, and their words stay refused. Gives back what is not kept.
    pub(super) fn keep_words_at_a_menu(
        &mut self,
        reply: oneshot::Sender<super::super::events::OwnerReply>,
        refused: &str,
        input: InputCapture,
    ) -> Option<(
        oneshot::Sender<super::super::events::OwnerReply>,
        InputCapture,
    )> {
        use super::super::events::{QUESTION_CAME_UP, QUESTION_ON_SCREEN};
        let at_credits = refused.contains(gwt_terminal::pty::CREDITS_ARE_ASKED_FOR);
        let at_a_menu = at_credits
            || refused.contains(gwt_terminal::pty::A_CHOICE_IS_OPEN)
            || [QUESTION_ON_SCREEN, QUESTION_CAME_UP].contains(&refused);
        let submits = std::str::from_utf8(&input.bytes).is_ok_and(|text| {
            let (body, submit) = super::super::agent_dispatch::split_pane_submit(text);
            submit.is_some() && !body.trim().is_empty()
        });
        let has_account = self.runtimes.get(&input.id).is_some_and(|runtime| {
            runtime.incarnation == input.incarnation
                && (at_credits
                    || runtime.pty.asks_for_usage_credits()
                    || self.goes_on_after_its_limit(&input.id, input.incarnation))
                && runtime
                    .agent
                    .as_ref()
                    .is_some_and(|agent| agent.snapshot.execution_account.is_some())
        });
        // What gwt itself types again has its own way to wait.
        let is_replay = self
            .account_switches
            .get(&input.id)
            .is_some_and(|state| state.replay_sent.is_some());
        if !at_a_menu || !submits || !has_account || is_replay || !input.typed || input.began {
            return Some((reply, input));
        }
        let now = Instant::now();
        self.words_at_a_menu.push(WordsAtAMenu {
            input,
            reply,
            refused: refused.into(),
            until: now + LIMIT_IS_TOLD_WITHIN,
        });
        self.settle_words_at_a_menu(now);
        None
    }

    fn settle_words_at_a_menu(&mut self, now: Instant) {
        for words in std::mem::take(&mut self.words_at_a_menu) {
            let (id, incarnation) = (&words.input.id, words.input.incarnation);
            if self.goes_on_after_its_limit(id, incarnation) {
                // These words take the place of gwt's own.
                if let Some(state) = self.account_switches.get_mut(id) {
                    state.replay.take_if(|replay| replay.as_str() == GO_ON);
                }
                let bytes = &words.input.bytes;
                self.remember_account_input(id, incarnation, bytes, InputBy::Text, now);
                let _ = words.reply.send(Ok(serde_json::json!({ "ok": true })));
            } else if now >= words.until
                || self
                    .runtimes
                    .get(id)
                    .is_none_or(|runtime| runtime.incarnation != incarnation)
            {
                let _ = words.reply.send(Err(words.refused));
            } else {
                self.words_at_a_menu.push(words);
            }
        }
    }

    pub(super) fn complete_account_turn(&mut self, id: &str, now: UtcTimestamp) {
        let Some(state) = self.account_switches.get_mut(id) else {
            return;
        };
        let quota_pending = state
            .request
            .as_ref()
            .is_some_and(|request| request.reason == AccountSwitchReason::RateLimit)
            || self.runtimes.get(id).is_some_and(|runtime| {
                let agent = runtime
                    .agent
                    .as_ref()
                    .map(|agent| agent.active.agent_id.as_str());
                let of_company = (runtime.agent.as_ref())
                    .is_some_and(|agent| companies::company_of_session(&agent.snapshot).is_some());
                runtime.pane.lock().ok().is_some_and(|pane| {
                    let screen = pane.screen().contents();
                    if of_company {
                        return gwt_core::usage::company_refusal::on_screen(&screen).is_some();
                    }
                    gwt_core::usage::detect_provider_limit_notice(&screen, now).is_some_and(
                        |notice| {
                            notice.provider == super::super::runtime_events::quota_provider(agent)
                        },
                    )
                })
            });
        if !quota_pending {
            state.mark_turn_completed(Instant::now());
        }
    }

    /// The tool told of a hook that says how far what was typed has got.
    pub(super) fn account_input_was_told(&mut self, id: &str, source_event: Option<&str>) {
        let Some(state) = self.account_switches.get_mut(id) else {
            return;
        };
        match source_event {
            Some("UserPromptSubmit") => state.prompt_was_heard(),
            Some("PostToolUse") => state.tool_ended(),
            Some("Interrupt") => state.forget_what_was_cut_off(),
            _ => {}
        }
    }

    pub(super) fn account_input_started(&mut self, id: &str, incarnation: u64) {
        if self.runtimes.get(id).is_some_and(|runtime| {
            runtime.incarnation == incarnation
                && runtime
                    .agent
                    .as_ref()
                    .is_some_and(|agent| agent.snapshot.execution_account.is_some())
        }) {
            self.account_switches
                .entry(id.into())
                .or_default()
                .input_writes += 1;
        }
    }

    pub(super) fn account_input_finished(&mut self, id: &str) {
        if let Some(state) = self.account_switches.get_mut(id) {
            state.input_writes = state.input_writes.saturating_sub(1);
        }
    }

    pub(super) fn next_account_switch_deadline(
        &self,
        now: Instant,
        wall: UtcTimestamp,
    ) -> Option<Instant> {
        self.account_switches
            .iter()
            .filter(|(id, state)| {
                (state.retired.is_some() || self.runtimes.contains_key(*id))
                    && state
                        .request
                        .as_ref()
                        .is_some_and(|request| !request.probing)
            })
            .filter_map(|(_, state)| state.next_check)
            .min()
            .map(|at| now + std::time::Duration::try_from(at - wall).unwrap_or_default())
            .into_iter()
            .chain(
                self.account_switches
                    .values()
                    .filter(|state| state.replay_incarnation.is_some())
                    .flat_map(|state| [state.replay_due, state.replay_notice_at])
                    .flatten()
                    .filter(|due| *due > now),
            )
            .chain(self.words_at_a_menu.iter().map(|words| words.until))
            .min()
    }

    pub(super) fn drive_account_switches(&mut self, now: UtcTimestamp) {
        self.settle_words_at_a_menu(Instant::now());
        let due: Vec<_> = self
            .account_switches
            .iter()
            .filter_map(|(id, state)| {
                let request = state.request.as_ref()?;
                let ready = !request.probing
                    && state.input_writes == 0
                    && !self.closing.contains_key(id)
                    && !self.pending.contains_key(id)
                    && !self.readiness.contains_key(id)
                    && if state.retired.is_some() {
                        state.next_check.is_some_and(|at| at <= now)
                    } else {
                        state.next_check.is_none_or(|at| at <= now)
                            && self
                                .runtimes
                                .get(id)
                                .is_some_and(|runtime| ready_to_switch(runtime, request))
                    };
                ready.then(|| id.clone())
            })
            .collect();
        for id in due {
            self.probe_account_pool(&id);
        }
        let replays: Vec<_> = self
            .account_switches
            .iter()
            .filter_map(|(id, state)| {
                let incarnation = state.replay_incarnation?;
                let runtime = self.runtimes.get(id)?;
                (state.replay_due.is_none_or(|due| due <= Instant::now())
                    && runtime.incarnation == incarnation
                    && state.input_writes == 0
                    && !self.readiness.contains_key(id)
                    && !self.closing.contains_key(id)
                    && state.replays_to(Self::runtime_status(runtime)))
                .then(|| (id.clone(), incarnation))
            })
            .collect();
        for (id, incarnation) in replays {
            self.replay_account_input(&id, incarnation);
        }
        let still_wait: Vec<_> = self
            .account_switches
            .iter_mut()
            .filter(|(_, state)| {
                state.replay_incarnation.is_some() && state.replay.as_deref() != Some(GO_ON)
            })
            .filter_map(|(id, state)| {
                let at = state.replay_notice_at.take_if(|at| *at <= Instant::now());
                at.map(|_| id.clone())
            })
            .collect();
        for id in still_wait {
            self.account_switch_notice(&id, REPLAY_WAITS);
        }
    }

    fn probe_account_pool(&mut self, id: &str) {
        let Some(state) = self.account_switches.get_mut(id) else {
            return;
        };
        let Some(request) = state.request.as_mut() else {
            return;
        };
        let source = if let Some(retired) = state.retired.as_ref() {
            &retired.source
        } else {
            &self.runtimes[id]
                .agent
                .as_ref()
                .expect("ready account switch")
                .snapshot
        };
        let tool = companies::tool_of_session(source);
        let root = self.root.clone();
        let source_id = source.id.clone();
        let model = source.model.clone();
        let allow_fresh_start = request.reason == AccountSwitchReason::RateLimit
            && self.runtimes.get(id).is_some_and(may_start_fresh);
        if source.exact_resume_session_id().is_none()
            && !allow_fresh_start
            && !request.no_other_account
            && state.retired.is_none()
        {
            // The authenticated native conversation may have been saved by the
            // provider after the launch snapshot was installed.
            self.refresh_owner_session_snapshot(id);
            if self.runtimes[id]
                .agent
                .as_ref()
                .is_none_or(|agent| agent.snapshot.exact_resume_session_id().is_none())
                && !self.account_switches[id]
                    .request
                    .as_ref()
                    .is_some_and(|request| request.account_deleted)
            {
                self.account_switches
                    .get_mut(id)
                    .expect("queued switch")
                    .request = None;
                self.account_switch_notice(
                    id,
                    "The provider has no conversation available to resume.",
                );
                return;
            }
        }
        let request = self
            .account_switches
            .get_mut(id)
            .expect("queued switch")
            .request
            .as_mut()
            .expect("queued switch request");
        let reason = request.reason;
        let current = request.account_id.clone();
        let list_other_tools = reason == AccountSwitchReason::Manual;
        request.probing = true;
        let waiting = self.account_switches[id].scheduled.clone();
        let issue = (reason == AccountSwitchReason::RateLimit)
            .then(|| {
                self.monitor_launch(id)
                    .or_else(|| self.account_switches[id].scheduled.clone())
            })
            .flatten()
            .and_then(|launch| launch.feedback.scheduler_launch_binding_issue_number());
        let request = self
            .account_switches
            .get_mut(id)
            .and_then(|state| state.request.as_ref())
            .expect("queued switch request");
        let id = id.to_owned();
        let incarnation = request.incarnation;
        let sender = self.sender.clone();
        self.input_jobs += 1;
        super::spawn_owner_worker(move || {
            let now = UtcTimestamp::now();
            let store = crate::execution_environments::load().and_then(|store| {
                store.learn_how_it_is_billed(&tool);
                store.for_project(&root)
            });
            let pool = store.map(|store| {
                let without_model = accounts_without_model(
                    &store.accounts,
                    &tool,
                    &current,
                    model.as_deref(),
                    |account| models_of_account(account, now),
                );
                AccountPoolProbe {
                    asked_for: reason,
                    missing_model: model.filter(|_| !without_model.is_empty()),
                    other_tool_is_free: issue.is_some_and(|issue| {
                        another_tool_can_start(&root, issue, &tool, signed_out)
                    }),
                    // A record that can't be read now is asked again before the
                    // pane goes on.
                    task_is_over: waiting.is_some_and(|launch| launch.is_over() == Ok(true)),
                    other_environments: if list_other_tools {
                        other_environment_names(&store, &root, &tool, &source_id)
                    } else {
                        Vec::new()
                    },
                    signed_in: accounts_to_go_on_with(
                        &store,
                        &tool,
                        &current,
                        reason,
                        &without_model,
                    ),
                }
            });
            let _ = sender.send(super::OwnerMessage::AccountPoolProbed {
                id,
                incarnation,
                pool,
            });
        });
    }

    pub(super) fn account_pool_probed(
        &mut self,
        id: &str,
        incarnation: u64,
        pool: std::io::Result<AccountPoolProbe>,
    ) {
        self.input_jobs -= 1;
        let Some(state) = self.account_switches.get_mut(id) else {
            return;
        };
        let Some(request) = state
            .request
            .as_mut()
            .filter(|request| request.incarnation == incarnation)
        else {
            return;
        };
        if pool
            .as_ref()
            .is_ok_and(|pool| pool.asked_for != request.reason)
        {
            // A limit came while the accounts for a switch by hand were read.
            // That list also holds accounts nobody chose for a limit.
            return;
        }
        request.probing = false;
        if state.input_writes != 0
            || self.stopping
            || (state.retired.is_none()
                && self
                    .runtimes
                    .get(id)
                    .is_none_or(|runtime| !ready_to_switch(runtime, request)))
        {
            return;
        }
        let now = UtcTimestamp::now();
        let Ok(pool) = pool else {
            state.next_check = Some(now + ACCOUNT_READ_RETRY);
            if !std::mem::replace(&mut request.read_failed, true) {
                self.account_switch_notice(
                    id,
                    "Could not read execution accounts for the switch. gwt tries again every minute.",
                );
            }
            return;
        };
        request.read_failed = false;
        if state.retired.is_some() && pool.task_is_over {
            self.end_stopped_wait(id);
            return;
        }
        if state.attempts.lacks_a_reset() {
            use gwt_core::usage::account_limits::{account_limits_path, read_account_limits};
            let limits = read_account_limits(&account_limits_path());
            state.attempts.learn_resets(&limits);
        }
        let signed_in = pool.signed_in.iter().map(String::as_str);
        // An explicit request goes to the account it names, or else looks at the
        // configured priority. A quota refusal instead walks forward from the
        // account that was refused.
        request.selected = match request.reason {
            AccountSwitchReason::Manual => asked_for_by_hand(
                signed_in.clone(),
                &request.account_id,
                request.chosen.as_deref(),
            )
            .map(str::to_owned),
            AccountSwitchReason::RateLimit => {
                let next = |pool: Vec<&str>| {
                    let next = state.attempts.next_account(pool, &request.account_id, now);
                    next.map(str::to_owned)
                };
                // The account the person chose first, while it has room.
                let chosen = signed_in
                    .clone()
                    .filter(|account| Some(*account) == request.chosen.as_deref());
                next(chosen.collect()).or_else(|| next(signed_in.clone().collect()))
            }
        };
        let missing_conversation = request.account_deleted
            && state.retired.is_none()
            && !(request.reason == AccountSwitchReason::RateLimit
                && may_start_fresh(&self.runtimes[id]))
            && self.runtimes[id]
                .agent
                .as_ref()
                .is_none_or(|agent| agent.snapshot.exact_resume_session_id().is_none());
        if missing_conversation || request.no_other_account {
            request.selected = None;
        }
        if request.selected.is_none()
            && request.reason == AccountSwitchReason::Manual
            && !request.account_deleted
        {
            state.request = None;
            let notice = pool.missing_model.map_or_else(
                || "There is no other signed-in account available to resume.".to_owned(),
                |model| format!("No other signed-in account can run {model}."),
            );
            self.account_switch_notice(id, &notice);
            return;
        }
        let reset = request
            .selected
            .is_none()
            .then(|| state.attempts.next_reset(signed_in, now))
            .flatten();
        state.next_check = request
            .selected
            .is_none()
            .then(|| next_account_check(reset, now));
        if state.retired.is_some() {
            if request.selected.is_none() && pool.other_tool_is_free && state.scheduled.is_some() {
                if let Some(refusal) = request.refusal.take() {
                    self.end_waiting_launch(id, until_first_reset(refusal, reset));
                    return;
                }
            }
            self.launch_switched_account(id);
            return;
        }
        if request.selected.is_none() && pool.other_tool_is_free {
            if let Some(refusal) = request.refusal.take() {
                // Every account of this tool is out of room. The scheduler
                // holds the tool and carries the work on with another one.
                let refusal = until_first_reset(refusal, reset);
                self.account_switches.remove(id);
                if at_work(&self.runtimes[id]) {
                    self.report_limit(id, refusal);
                } else {
                    self.hand_limit_to_scheduler(id, refusal);
                }
                return;
            }
        }
        if request.no_other_account {
            // Nothing can take the work over. The pane stays with its limit,
            // and the scheduler holds the tool.
            let refusal = request.refusal.take();
            self.account_switches.remove(id);
            let ended = self.runtimes[id].pty.try_wait().ok().flatten().is_some();
            match refusal {
                Some(refusal) if ended => self.hand_limit_to_scheduler(id, refusal),
                Some(refusal) => self.report_limit(id, refusal),
                None => {}
            }
            return;
        }
        let Some(incarnation) = self.runtimes.get(id).map(|runtime| runtime.incarnation) else {
            return;
        };
        let detail = if request.selected.is_some() {
            crate::pm_limit::RESUMING_ELSEWHERE.into()
        } else if missing_conversation && !pool.signed_in.is_empty() {
            "Waiting to resume (the tool has no saved conversation)".into()
        } else if request.account_deleted && reset.is_none() {
            deleted_account_hold(&pool.other_environments)
        } else if let Some(reset) = reset {
            format!(
                "{} {})",
                crate::pm_limit::ACCOUNT_RESETS_AT,
                reset.to_rfc3339()
            )
        } else {
            crate::pm_limit::ACCOUNT_RESET_UNKNOWN.into()
        };
        let agent = self.runtimes[id]
            .agent
            .as_ref()
            .expect("ready account switch");
        state.waiting_window = Some(crate::SchedulerWindowObservation {
            monitor_owned: agent.snapshot.launch_route == gwt_agent::LaunchRoute::Autonomous,
            window_id: id.into(),
            issue_number: agent.snapshot.linked_issue_number,
            status: WindowProcessStatus::Waiting,
            review_dispatch: agent.snapshot.review_dispatch,
            hold_reason: Some(detail.clone()),
            last_output_at: None,
            session_id: Some(agent.snapshot.id.clone()),
            // Its process ends, and the task goes on with the next account.
            task_agent: Some(
                crate::task_state::TaskAgent::new(
                    WindowProcessStatus::Waiting,
                    true,
                    true,
                    Some(&detail),
                )
                .into_owned(),
            ),
        });
        self.publish_status(
            id.into(),
            incarnation,
            WindowProcessStatus::Waiting,
            Some(detail),
            false,
        );
        let runtime = self.runtimes.remove(id).expect("ready account switch");
        let (reply, _) = oneshot::channel();
        self.start_close(id.into(), runtime, CloseCause::AccountSwitch, reply);
    }

    /// The scheduler holds the tool of a pane that goes on living.
    fn report_limit(&mut self, id: &str, refusal: crate::SchedulerFailure) {
        let detail = self
            .runtimes
            .get(id)
            .and_then(|runtime| runtime.detail.clone())
            .unwrap_or_else(|| LIMIT_DETAIL.into());
        self.runtime_monitor_failure(id, &detail, Some(refusal), false);
    }

    /// What a limit does when another tool is free: the scheduler holds this
    /// tool, and the work goes on in a new session of the other one. Two
    /// sessions never write to one worktree, and the scheduler starts none
    /// while this pane lives, so the pane ends first. Its conversation and its
    /// output stay.
    fn hand_limit_to_scheduler(&mut self, id: &str, refusal: crate::SchedulerFailure) {
        let Some(runtime) = self.runtimes.get_mut(id) else {
            return;
        };
        let detail = runtime
            .detail
            .clone()
            .unwrap_or_else(|| LIMIT_DETAIL.into());
        let Some(agent) = runtime.agent.as_mut() else {
            return;
        };
        agent.monitor_terminal_failure = Some((detail, Some(refusal)));
        if !matches!(
            runtime.pty_status,
            WindowProcessStatus::Error | WindowProcessStatus::Stopped
        ) {
            runtime.pty_status = WindowProcessStatus::Stopped;
            runtime.hook_status = None;
        }
        // Its limit is the scheduler's now: this pane waits for nothing.
        runtime.policy.quota_hold = None;
        let runtime = self.runtimes.remove(id).expect("limited account pane");
        let (reply, _) = oneshot::channel();
        self.start_close(id.into(), runtime, CloseCause::DiagnosticExit, reply);
    }

    /// The task was stopped while its pane waited for an account. A stop is
    /// final, so an account that frees later starts nothing.
    fn end_stopped_wait(&mut self, id: &str) {
        let Some(launch) = self
            .account_switches
            .remove(id)
            .and_then(|state| state.scheduled)
        else {
            return;
        };
        self.publish_status(
            id.into(),
            launch.incarnation,
            WindowProcessStatus::Stopped,
            Some("The task was stopped while it waited for an account.".into()),
            true,
        );
    }

    /// The pane closed to go on with another account, and could not. It waits
    /// for no limit any more, so its window says what stopped it.
    fn end_refused_move(&mut self, id: &str, incarnation: u64, error: &str) {
        self.discard_account_switch(id);
        self.account_switch_notice(id, error);
        self.publish_status(
            id.into(),
            incarnation,
            WindowProcessStatus::Stopped,
            Some(error.into()),
            true,
        );
    }

    /// Another tool became free while the stopped pane waited for an account.
    /// Its launch ends as if it had closed on the limit just now.
    fn end_waiting_launch(&mut self, id: &str, refusal: crate::SchedulerFailure) {
        let Some(launch) = self
            .account_switches
            .remove(id)
            .and_then(|state| state.scheduled)
        else {
            return;
        };
        let detail = "Every account of this tool reached its usage limit. Another tool goes on.";
        self.publish_status(
            id.into(),
            launch.incarnation,
            WindowProcessStatus::Stopped,
            Some(detail.into()),
            true,
        );
        self.input_jobs += 1;
        let sender = self.sender.clone();
        super::spawn_owner_worker(move || {
            let result = launch
                .closed(Some(&(detail.to_owned(), Some(refusal))), false)
                .map(|()| None);
            let _ = sender.send(super::OwnerMessage::MonitorFailureFinished {
                id: launch.id,
                incarnation: launch.incarnation,
                result,
            });
        });
    }

    /// The pane that goes on with the next account is still the one that the
    /// scheduler started for the task, so its limits and its end count there.
    pub(super) fn carry_scheduled_launch(&mut self, id: &str) {
        let Some(launch) = self
            .account_switches
            .get_mut(id)
            .and_then(|state| state.scheduled.take())
        else {
            return;
        };
        let Some(agent) = self
            .runtimes
            .get_mut(id)
            .and_then(|runtime| runtime.agent.as_mut())
            .filter(|agent| agent.feedback.is_none())
        else {
            return;
        };
        agent.feedback = Some(launch.feedback);
        agent.monitor_owner = Some((launch.root, launch.materializer_id));
        agent.monitor_source = launch.source;
    }

    pub(super) fn account_switch_retired(&mut self, id: &str, runtime: &WindowRuntime) {
        let Some(state) = self.account_switches.get_mut(id) else {
            return;
        };
        if state
            .request
            .as_ref()
            .is_none_or(|request| request.incarnation != runtime.incarnation)
        {
            return;
        }
        let Some(agent) = runtime.agent.as_ref() else {
            return;
        };
        state
            .task_files
            .extend(runtime._initial_prompt_file.clone());
        // Before the scheduler acknowledged the launch there is nothing to carry.
        state.scheduled = super::monitor_launch_for_agent(id, runtime.incarnation, agent)
            .filter(|launch| launch.source.is_some());
        let source = gwt_agent::session_ledger::load_session_candidate(
            &gwt_core::paths::gwt_sessions_dir(),
            &agent.snapshot.id,
        );
        let Some(source) = source else {
            self.end_refused_move(
                id,
                runtime.incarnation,
                "The saved conversation could not be loaded after stopping its account.",
            );
            return;
        };
        let (rows, cols) = runtime
            .pane
            .lock()
            .map(|pane| pane.screen().size())
            .unwrap_or((24, 80));
        state.retired = Some(RetiredAccountPane { source, cols, rows });
        self.launch_switched_account(id);
    }

    fn launch_switched_account(&mut self, id: &str) {
        let Some(state) = self.account_switches.get_mut(id) else {
            return;
        };
        let Some(request) = state.request.as_mut() else {
            return;
        };
        let Some(account_id) = request.selected.take() else {
            return;
        };
        // A stop finds no process to end here, so the pane asks by itself.
        match state.scheduled.as_ref().map(|launch| launch.is_over()) {
            Some(Ok(true)) => {
                self.end_stopped_wait(id);
                return;
            }
            Some(Err(error)) => {
                tracing::warn!(%error, window_id = id, "account switch waits for the scheduler's record");
                state.next_check = Some(UtcTimestamp::now() + ACCOUNT_READ_RETRY);
                return;
            }
            Some(Ok(false)) | None => {}
        }
        let (reason, incarnation) = (request.reason, request.incarnation);
        let retired = state.retired.take().expect("closed account pane");
        if reason == AccountSwitchReason::RateLimit && state.replay.is_none() {
            state.replay = pm_start_that_was_refused(&retired.source, &account_id);
            state.replay_wakes = false;
        }
        state.request = None;
        state.next_check = None;
        let lineage = crate::project_execution_policy::session_lineage(&self.root, &retired.source);
        if let Err(error) = crate::project_execution_policy::admission(&self.root, &lineage) {
            self.end_refused_move(id, incarnation, &error);
            return;
        }
        let (reply, mut receipt) = oneshot::channel();
        self.restore_saved_session_with_account(
            OwnerCommand::RestoreSavedSession {
                id: id.into(),
                operation_id: uuid::Uuid::new_v4().to_string(),
                source_session_id: retired.source.id.clone(),
                expected_source: Box::new(retired.source),
                origin: SessionLaunchOrigin::UserRestart,
                cols: retired.cols,
                rows: retired.rows,
            },
            reply,
            Some((account_id, reason)),
        );
        if let Ok(Err(error)) = receipt.try_recv() {
            self.end_refused_move(id, incarnation, &error);
        }
    }

    /// The agent went on by itself before it was moved for its limit. A limit
    /// that still shows on its screen is asked about again.
    pub(super) fn agent_works_again(&mut self, id: &str, incarnation: u64) {
        let Some(state) = self.account_switches.get_mut(id) else {
            return;
        };
        let Some(request) = state.request.as_mut().filter(|request| {
            request.incarnation == incarnation && request.reason == AccountSwitchReason::RateLimit
        }) else {
            return;
        };
        if state.retired.is_some() {
            return;
        }
        if request.account_deleted {
            // Its account is still gone: it moves once the turn is over.
            request.reason = AccountSwitchReason::Manual;
            request.refusal = None;
            request.no_other_account = false;
            // What is being read now answers for the limit, not for this.
            request.probing = false;
        } else {
            state.request = None;
        }
        state.next_check = None;
        state.replay = None;
    }

    pub(super) fn discard_account_switch(&mut self, id: &str) {
        self.account_switches.remove(id);
    }

    pub(super) fn cancel_account_switch_request(&mut self, id: &str, incarnation: u64) {
        if self.account_switches.get(id).is_some_and(|state| {
            state
                .request
                .as_ref()
                .is_some_and(|request| request.incarnation == incarnation)
        }) {
            self.discard_account_switch(id);
        }
    }

    pub(super) fn arm_account_input_replay(&mut self, id: &str, incarnation: u64) {
        let starts_with_words = self
            .runtimes
            .get(id)
            .and_then(|runtime| runtime.agent.as_ref())
            .is_some_and(|agent| starts_with_words_of_its_own(&agent.snapshot));
        if let Some(state) = self.account_switches.get_mut(id) {
            state.replay_incarnation = state.replay.as_ref().map(|_| incarnation);
            state.waiting_window = None;
            state.replay_due = None;
            state.start_turn = if starts_with_words {
                StartTurn::ToCome
            } else {
                StartTurn::NoWords
            };
            state.start_turn_until = Some(Instant::now() + START_TURN_WAIT);
            state.replay_notice_at = Some(Instant::now() + REPLAY_NOTICE);
        }
    }

    /// A hook of the agent told of a turn.
    pub(super) fn account_turn_was_heard(&mut self, id: &str) {
        if let Some(state) = self.account_switches.get_mut(id) {
            state.start_turn_was_heard();
        }
    }

    /// A gwt that started again has opened the conversation of a pane that
    /// waits here for an account. The new pane is given what the old one was
    /// to go on with, and knows which accounts refused it; refused once more, it
    /// waits as any other does.
    pub(super) fn go_on_with_opened_conversation(
        &mut self,
        session_id: &str,
        id: &str,
        incarnation: u64,
    ) {
        let waits = self.account_switches.iter().find_map(|(old, state)| {
            let retired = state.retired.as_ref()?;
            (retired.source.id == session_id).then(|| old.clone())
        });
        let Some(old) = waits.and_then(|old| self.account_switches.remove(&old)) else {
            return;
        };
        let state = AccountSwitchState {
            attempts: old.attempts,
            task_files: old.task_files,
            replay: old.replay,
            replay_wakes: old.replay_wakes,
            replay_ends_with: old.replay_ends_with,
            ..Default::default()
        };
        self.account_switches.insert(id.into(), state);
        self.arm_account_input_replay(id, incarnation);
    }

    pub(super) fn account_switch_observations(
        &self,
    ) -> impl Iterator<Item = crate::SchedulerWindowObservation> + '_ {
        self.account_switches
            .values()
            .filter_map(|state| state.waiting_window.clone())
    }

    /// Whether the agent of a pane stands still at its usage limit, or was moved
    /// for it and has not heard yet what to go on with.
    pub(super) fn stands_at_a_limit(&self, id: &str) -> bool {
        (self.runtimes.get(id)).is_some_and(|runtime| runtime.policy.quota_hold.is_some())
            || self.account_switches.get(id).is_some_and(|state| {
                state.replay_incarnation.is_some()
                    || state
                        .request
                        .as_ref()
                        .is_some_and(|request| request.reason == AccountSwitchReason::RateLimit)
            })
    }

    pub(super) fn is_account_switch_waiting(&self, id: &str) -> bool {
        self.account_switches
            .get(id)
            .is_some_and(|state| state.waiting_window.is_some())
    }

    pub(super) fn replay_account_input(&mut self, id: &str, incarnation: u64) {
        // It waits for the question the new account's screen may ask first.
        if self.choice_is_open(id) {
            return;
        }
        let Some(state) = self.account_switches.get_mut(id) else {
            return;
        };
        if self
            .runtimes
            .get(id)
            .is_none_or(|runtime| runtime.pty.has_unsent_user_input())
        {
            return;
        }
        if state.replay_incarnation == Some(incarnation) && state.start_turn == StartTurn::ToCome {
            // Where no hook tells of that turn, the replay is not kept back for
            // ever.
            let now = Instant::now();
            if *state.replay_due.get_or_insert(now + START_TURN_WAIT) > now {
                return;
            }
            state.start_turn = StartTurn::Heard;
        }
        let Some(mut text) = state.take_replay(incarnation) else {
            return;
        };
        if !text.ends_with('\r') {
            text.push('\r');
        }
        state.replay_due = None;
        state.replay_sent = Some((incarnation, text.clone(), state.replay_wakes));
        let bytes = text.clone().into_bytes();
        let (reply, mut refused) = oneshot::channel();
        self.request(
            super::OwnerRequest {
                project_key: self.project_key.clone(),
                command: OwnerCommand::SendInput {
                    id: id.into(),
                    incarnation,
                    text,
                },
            },
            reply,
        );
        if matches!(refused.try_recv(), Ok(Err(_))) {
            if let Some(state) = self.account_switches.get_mut(id) {
                state.end_replay(incarnation, &bytes, false, Instant::now());
            }
        }
    }

    fn account_switch_notice(&self, id: &str, message: &str) {
        tracing::info!(
            window_id = id,
            message,
            "execution account switch unavailable"
        );
        let _ = self.events.send(OwnerEvent::Notice {
            level: "warning".into(),
            message: message.into(),
            issue_number: self.runtimes.get(id).and_then(|runtime| {
                runtime
                    .agent
                    .as_ref()
                    .and_then(|agent| agent.snapshot.linked_issue_number)
            }),
        });
    }
}

/// Whether gwt starts the conversation of this Session with words that an agent
/// answers first, as the launch of a restored Session decides.
fn starts_with_words_of_its_own(session: &gwt_agent::Session) -> bool {
    session.session_mode != gwt_agent::SessionMode::Resume
        && crate::pm_registry::is_canonical_pm_worktree(&session.worktree_path)
        && crate::pm_registry::pm_autonomous_bootstrap_allowed(&session.worktree_path)
}

/// A Project Manager that was refused at its very start looks at what waits for
/// it once there is room. Only a conversation opened as it is starts without
/// these words.
fn pm_start_that_was_refused(source: &gwt_agent::Session, account_id: &str) -> Option<String> {
    use crate::conversation_move::{conversation_move, ConversationMove};
    let tool = source.agent_id.command();
    (crate::pm_registry::is_canonical_pm_worktree(&source.worktree_path)
        && conversation_move(source, tool, Some(account_id), None) == ConversationMove::Resume)
        .then(|| crate::pm_registry::pm_bootstrap_prompt(&source.agent_id).to_owned())
}

/// The signed-in accounts a switch may choose from. A quota refusal switches
/// unasked, so it leaves a plan only for an account the person added or turned
/// on since that is so (tools-and-accounts FR-053).
fn accounts_to_go_on_with(
    store: &crate::execution_environments::Store,
    tool: &str,
    current: &str,
    reason: AccountSwitchReason,
    without_model: &[String],
) -> Vec<String> {
    // Never where each use is billed before the person said so
    // (tools-and-accounts FR-008), also when the account it ran on is deleted.
    let waiting = store.accounts_that_wait_for_a_yes();
    let accounts: Vec<Account> = store.accounts_in_order(tool).into_iter().cloned().collect();
    switch_candidates(
        &accounts,
        tool,
        current,
        reason,
        |account| {
            !waiting.contains(&account.id)
                && !without_model.contains(&account.id)
                && crate::account_homes::pool_sign_in(account).is_some()
        },
        |account| store.running_work_stays_away(account),
    )
}

fn switch_candidates(
    accounts: &[Account],
    tool: &str,
    current: &str,
    reason: AccountSwitchReason,
    signed_in: impl Fn(&Account) -> bool,
    stays_away: impl Fn(&Account) -> bool,
) -> Vec<String> {
    let may_take_all = reason != AccountSwitchReason::RateLimit
        || accounts
            .iter()
            .any(|account| account.id == current && stays_away(account));
    accounts
        .iter()
        .filter(|account| {
            account.tool == tool && (may_take_all || !stays_away(account)) && signed_in(account)
        })
        .map(|account| account.id.clone())
        .collect()
}

/// The accounts that can't run the model a conversation started with, so that a
/// move never fails or goes on with a lesser one. Only what an account lists
/// says so: a model missing from the list of its own account is one the lists
/// don't cover.
fn accounts_without_model(
    accounts: &[Account],
    tool: &str,
    current: &str,
    model: Option<&str>,
    models_of: impl Fn(&Account) -> Option<Vec<String>>,
) -> Vec<String> {
    let Some(model) = model else {
        return Vec::new();
    };
    let lacks = |account: &Account| {
        models_of(account).is_some_and(|models| !models.iter().any(|listed| listed == model))
    };
    let of_tool = || accounts.iter().filter(|account| account.tool == tool);
    if of_tool().any(|account| account.id == current && lacks(account)) {
        return Vec::new();
    }
    of_tool()
        .filter(|account| account.id != current && lacks(account))
        .map(|account| account.id.clone())
        .collect()
}

/// Codex keeps the list of each account in its home. No other tool says which
/// models an account may use before it is asked for one. Codex renews a list
/// only while that account is in use, so an old one says nothing.
fn models_of_account(account: &Account, now: UtcTimestamp) -> Option<Vec<String>> {
    if account.tool != gwt_agent::AgentId::Codex.command() {
        return None;
    }
    crate::launch_wizard::codex_models::listed_models(
        account.credential_home.as_deref().map(std::path::Path::new),
        now,
    )
    .filter(|models| !models.is_empty())
}

fn other_environment_names(
    store: &crate::execution_environments::Store,
    root: &std::path::Path,
    tool: &str,
    session_id: &str,
) -> Vec<String> {
    let pm = crate::pm_registry::session_is_registered_pm(
        &crate::pm_registry::pm_prefs_path_for_repo_path(root),
        session_id,
    );
    let explicit = pm.then(|| store.pm_list().1);
    if let Some(list) = explicit {
        return list
            .into_iter()
            .filter(|env| env.via_tool != tool)
            .map(|env| env.name.clone())
            .collect();
    }
    let Ok(prefs) = crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(root))
    else {
        return Vec::new();
    };
    crate::execution_environments::project_list(store, &prefs)
        .1
        .into_iter()
        .filter(|env| env.tool != tool)
        .map(|env| {
            store
                .environment(&env.environment_id)
                .map_or(env.tool, |definition| definition.name.clone())
        })
        .collect()
}

fn deleted_account_hold(other_environments: &[String]) -> String {
    if other_environments.is_empty() {
        return "Waiting to resume (no signed-in account for this tool)".into();
    }
    format!(
        "Waiting to resume (other tools only). Start a new conversation to use: {}.",
        other_environments.join(", "),
    )
}

/// The tool is held until its first account has room again, not until the
/// last one that was tried.
fn until_first_reset(
    mut refusal: crate::SchedulerFailure,
    reset: Option<UtcTimestamp>,
) -> crate::SchedulerFailure {
    if let (crate::SchedulerFailure::ProviderUsageLimit { resets_at, .. }, Some(reset)) =
        (&mut refusal, reset)
    {
        *resets_at = Some(reset.to_rfc3339());
    }
    refusal
}

/// Whether no sign-in of `tool` can start anything on this computer.
fn signed_out(tool: &str) -> bool {
    crate::scheduler::tool_sign_in_is_missing(
        tool,
        gwt_agent::LaunchRuntimeTarget::Host,
        crate::scheduler::provider_auth_state_from_env,
    )
}

/// Whether the project can start `issue` now with a tool other than `tool`.
fn another_tool_can_start(
    root: &std::path::Path,
    issue: u64,
    tool: &str,
    signed_out: impl Fn(&str) -> bool,
) -> bool {
    let path = crate::scheduler_prefs_path_for_repo_path(root);
    let tool = crate::scheduler::normalize_scheduler_provider(tool);
    crate::load_scheduler_prefs(&path).is_ok_and(|prefs| {
        // A project that is stopping or off starts nothing in its place.
        prefs.enabled
            && prefs.tools_for_issue(issue).iter().any(|(other, reason)| {
                reason.is_none() && Some(other) != tool.as_ref() && !signed_out(other)
            })
    })
}

/// Whether the agent of a living pane may still be at work. A tool can go on
/// past its limit until its turn ends, so only a turn that ended, or that the
/// tool itself says was refused, lets another tool take the work. A hold is
/// made only for an agent that stopped, also when its tool does not say so.
fn at_work(runtime: &WindowRuntime) -> bool {
    let stopped = runtime.policy.quota_refusal_reported
        || runtime.policy.quota_hold.is_some()
        || matches!(
            runtime.hook_status,
            Some(WindowProcessStatus::Idle | WindowProcessStatus::Waiting)
        );
    !stopped && runtime.pty.try_wait().ok().flatten().is_none()
}

/// An agent that never took a turn has no conversation to lose.
fn may_start_fresh(runtime: &WindowRuntime) -> bool {
    runtime.hook_status == Some(WindowProcessStatus::Starting)
}

fn ready_to_switch(runtime: &WindowRuntime, request: &SwitchRequest) -> bool {
    runtime.incarnation == request.incarnation
        && runtime.agent.as_ref().is_some_and(|agent| {
            agent.pending_fresh.is_none()
                && agent.pending_continue.is_none()
                && !agent.binding_repair_inflight
                && !agent.monitor_commit_inflight
                && !agent.monitor_answer_inflight
        })
        && runtime.policy.approval.is_none()
        && (request.reason == AccountSwitchReason::RateLimit
            || (OwnerState::runtime_status(runtime) == WindowProcessStatus::Idle
                && !runtime.pty.has_unsent_user_input()))
}

#[cfg(test)]
mod tests {
    use super::{AccountSwitchState, InputBy, Instant, SubmittedInput};
    #[cfg(unix)]
    use super::{InputCapture, OwnerState};

    #[test]
    fn a_quota_refusal_moves_to_no_key_that_stays_away_from_running_work() {
        use gwt_agent::AccountSwitchReason::{Manual, RateLimit};
        let accounts = ["plan-1", "key", "plan-2"].map(|id| super::Account {
            id: id.into(),
            tool: "codex".into(),
            name: id.into(),
            credential_home: None,
            added_at: None,
            origin: None,
            sign_in_identity: None,
            api_key_end: None,
            added_on_phone: None,
        });
        let candidates = |accounts: &[super::Account], current: &str, reason| {
            super::switch_candidates(
                accounts,
                "codex",
                current,
                reason,
                |_| true,
                |account| account.id == "key",
            )
        };
        let now = "2026-12-25T00:00:00Z".parse().unwrap();
        let next = |accounts: &[super::Account], current: &str| {
            let mut attempt = super::PoolSwitchAttempt::default();
            attempt.record_limit(current, None, now);
            let pool = candidates(accounts, current, RateLimit);
            attempt
                .next_account(pool.iter().map(String::as_str), current, now)
                .map(str::to_owned)
        };
        assert_eq!(next(&accounts, "plan-1").as_deref(), Some("plan-2"));
        // Only the key is left: wait for the plan instead.
        assert_eq!(next(&accounts[..2], "plan-1"), None);
        // Someone who already pays by key, or who asks to switch, may use it.
        assert_eq!(next(&accounts, "key").as_deref(), Some("plan-2"));
        assert_eq!(candidates(&accounts, "key", RateLimit).len(), 3);
        assert_eq!(candidates(&accounts, "plan-1", Manual).len(), 3);
    }

    #[test]
    fn running_work_never_goes_on_where_each_use_is_billed_without_a_yes() {
        use gwt_agent::AccountSwitchReason::{Manual, RateLimit};
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let sign_in = |home: &std::path::Path, auth: &str| {
            std::fs::create_dir_all(home).unwrap();
            std::fs::write(home.join("auth.json"), auth).unwrap();
        };
        // Samples, not keys anybody could use.
        let by_key = r#"{"auth_mode":"apikey","OPENAI_API_KEY":"fixture"}"#;
        sign_in(&home.path().join(".codex"), by_key);
        let mut store = crate::execution_environments::Store::default();
        store.register_account("codex");
        let mut plans = Vec::new();
        for _ in 0..2 {
            let plan = store.add_pool_account("codex").unwrap();
            let home = std::path::PathBuf::from(plan.credential_home.unwrap());
            sign_in(&home, r#"{"tokens":{"refresh_token":"fixture"}}"#);
            plans.push(plan.id);
        }
        let next = |store: &_, current: &str, reason| {
            super::accounts_to_go_on_with(store, "codex", current, reason, &[])
        };
        for reason in [RateLimit, Manual] {
            assert_eq!(next(&store, &plans[0], reason), plans, "{reason:?}");
        }
        // The plan it ran on was deleted, and one is left. Then none is.
        store.delete_account(&plans[0]);
        assert_eq!(next(&store, &plans[0], Manual), plans[1..]);
        store.delete_account(&plans[1]);
        assert_eq!(next(&store, &plans[1], Manual), [""; 0]);
        store.set_account_used("codex", true, &[]).unwrap();
        assert_eq!(next(&store, &plans[1], Manual), ["codex"]);
    }

    /// tools-and-accounts FR-053: an update moves no running work to a key that
    /// was on before. Turned off and on, it is like any other account.
    #[test]
    fn running_work_goes_on_with_a_key_only_once_the_person_turned_it_on() {
        use gwt_agent::AccountSwitchReason::RateLimit;
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut store = crate::execution_environments::Store::default();
        let mut ids = Vec::new();
        for auth in [
            r#"{"tokens":{"refresh_token":"fixture"}}"#,
            r#"{"auth_mode":"apikey","OPENAI_API_KEY":"fixture"}"#,
        ] {
            let account = store.add_pool_account("codex").unwrap();
            let home = std::path::PathBuf::from(account.credential_home.unwrap());
            std::fs::write(home.join("auth.json"), auth).unwrap();
            ids.push(account.id);
        }
        // Added as a key before this was kept.
        store.accounts[1].api_key_end = Some("ture".into());
        let saved = serde_json::to_value(&store).unwrap();
        assert!(saved.get("running_work_may_take").is_none());
        let next =
            |store: &_| super::accounts_to_go_on_with(store, "codex", &ids[0], RateLimit, &[]);
        assert_eq!(next(&store), ids[..1]);
        assert_eq!(
            store.accounts_only_new_work_takes(),
            [ids[1].clone()].into()
        );
        store.set_account_used(&ids[1], false, &[]).unwrap();
        assert!(store.accounts_only_new_work_takes().is_empty(), "it is off");
        store.set_account_used(&ids[1], true, &[]).unwrap();
        assert_eq!(next(&store), ids);
        assert!(store.accounts_only_new_work_takes().is_empty());
    }

    #[test]
    fn a_switch_goes_only_to_an_account_that_runs_the_same_model() {
        let homes = tempfile::tempdir().unwrap();
        let now: super::UtcTimestamp = "2026-12-26T00:00:00Z".parse().unwrap();
        let listed_at = |id: &str, models: Option<&[&str]>, fetched_at: &str| {
            let home = homes.path().join(id);
            std::fs::create_dir_all(&home).unwrap();
            if let Some(models) = models {
                let models: Vec<_> = models
                    .iter()
                    .map(|slug| serde_json::json!({"slug": slug, "visibility": "hide"}))
                    .collect();
                std::fs::write(
                    home.join("models_cache.json"),
                    serde_json::json!({"fetched_at": fetched_at, "models": models}).to_string(),
                )
                .unwrap();
            }
            super::Account {
                id: id.into(),
                tool: "codex".into(),
                name: id.into(),
                credential_home: Some(home.display().to_string()),
                added_at: None,
                origin: None,
                sign_in_identity: None,
                api_key_end: None,
                added_on_phone: None,
            }
        };
        let account = |id: &str, models| listed_at(id, models, "2026-12-20T00:00:00Z");
        let accounts = [
            account("pro", Some(&["large", "small"])),
            account("free", Some(&["small"])),
            account("new", None),
            account("team", Some(&["large"])),
            // Not used for more than a week: what it runs now is not known.
            listed_at("rested", Some(&["old"]), "2026-12-18T23:59:59Z"),
        ];
        let without = |current: &str, model| {
            super::accounts_without_model(&accounts, "codex", current, model, |account| {
                super::models_of_account(account, now)
            })
        };
        assert_eq!(without("pro", Some("large")), ["free"]);
        assert_eq!(without("pro", Some("small")), ["team"]);
        // The lists don't know this model, or the tool picks it itself.
        assert!(without("pro", Some("experimental")).is_empty());
        assert!(without("pro", None).is_empty());

        // AC-021: nothing goes to the account without the model, and the work
        // goes on where it was once that account has room again.
        let reset = "2026-12-26T05:00:00Z".parse().unwrap();
        let mut attempt = super::PoolSwitchAttempt::default();
        attempt.record_limit("pro", Some(reset), now);
        let pool: Vec<_> = accounts[..2]
            .iter()
            .map(|account| account.id.as_str())
            .filter(|id| {
                !without("pro", Some("large"))
                    .iter()
                    .any(|other| other == id)
            })
            .collect();
        let next = |now: &str| attempt.next_account(pool.clone(), "pro", now.parse().unwrap());
        assert_eq!(next("2026-12-26T04:59:00Z"), None);
        assert_eq!(next("2026-12-26T05:00:00Z"), Some("pro"));
    }

    #[test]
    fn account_switch_deletion_hold_names_other_tools_without_resuming() {
        assert_eq!(
            super::deleted_account_hold(&["Claude Code".into()]),
            "Waiting to resume (other tools only). Start a new conversation to use: Claude Code."
        );
        assert_eq!(
            super::deleted_account_hold(&[]),
            "Waiting to resume (no signed-in account for this tool)"
        );
    }

    #[test]
    fn a_pane_without_an_account_always_has_a_next_check() {
        let now = "2026-12-25T00:00:00Z".parse().unwrap();
        let minutes = |minutes| now + time::Duration::minutes(minutes);
        // No account is signed in, or none says when it resets.
        assert_eq!(super::next_account_check(None, now), minutes(5));
        // An account may be signed in long before a distant reset.
        assert_eq!(
            super::next_account_check(Some(minutes(180)), now),
            minutes(5)
        );
        assert_eq!(super::next_account_check(Some(minutes(2)), now), minutes(2));
    }

    /// The agent of a pane that the scheduler started for #42.
    #[cfg(unix)]
    fn scheduled_agent(
        state: &super::OwnerState,
        root: &std::path::Path,
        snapshot: &gwt_agent::Session,
        current: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> super::super::AgentRuntimeRecord {
        super::super::AgentRuntimeRecord {
            feedback: Some(super::super::super::launch_payload::LaunchFeedbackContext {
                client_id: "__issue_monitor__".into(),
                title: "Issues".into(),
                scheduler_issue_number: Some(42),
                scheduler_delivery_id: Some("delivery-42".into()),
                scheduler_project_root: Some(root.into()),
                scheduler_session_mode: Some(gwt_agent::SessionMode::Normal),
                scheduler_autonomous_handoff: None,
                scheduler_autonomous_submit_started: false,
                scheduler_review_dispatch: false,
                pending_review_dispatch: None,
            }),
            monitor_owner: Some((root.into(), "materializer".into())),
            monitor_terminal_failure: None,
            monitor_answer_inflight: false,
            binding_repair_inflight: false,
            monitor_source: None,
            monitor_ack_replies: Vec::new(),
            monitor_adopt_claim: false,
            monitor_commit_inflight: false,
            monitor_ready: false,
            monitor_retry_at: None,
            monitor_startup_reported: false,
            monitor_startup_at: None,
            current,
            active: super::super::tests::active_fixture(root, snapshot),
            snapshot: snapshot.clone(),
            capability_token: None,
            issuer: state.issuer.clone(),
            pending_fresh: None,
            pending_fresh_activation_poll_at: None,
            pending_continue: None,
            purpose_title: None,
            readiness_deadline: None,
        }
    }

    /// launch-resolver FR-024: with every account of the tool at its limit,
    /// the work goes to another tool that is free, and waits only without one.
    /// The pane of the borrowed fixture runs `/bin/sh`.
    #[cfg(unix)]
    #[test]
    fn a_limit_on_every_account_goes_to_the_scheduler_when_another_tool_is_free() {
        use super::super::{tests::unbound_fixture, CloseCause, OwnerMessage};
        use crate::persistence::WindowState::{Idle, Running};
        for (no_other_account, other_tool_is_free, hook_status, held) in [
            (false, true, Idle, false),
            (false, true, Running, false),
            // Its tool does not tell that the turn ended, but gwt saw it.
            (false, true, Running, true),
            (false, false, Idle, false),
            (true, true, Idle, false),
            (true, true, Running, false),
            (true, false, Idle, false),
        ] {
            let root = tempfile::tempdir().unwrap();
            let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
            let (snapshot, pane) = unbound_fixture(root.path());
            let (mut state, receiver, _handle) = super::super::owner_fixture(root.path());
            let current = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
            state
                .install_pane("pane".into(), 1, pane, current.clone())
                .unwrap();
            state.runtimes.get_mut("pane").unwrap().agent =
                Some(scheduled_agent(&state, root.path(), &snapshot, current));
            let runtime = state.runtimes.get_mut("pane").unwrap();
            runtime.hook_status = Some(hook_status);
            runtime.policy.quota_hold = held.then(|| crate::SchedulerFailure::ProviderUsageLimit {
                provider: "codex".into(),
                resets_at: None,
                evidence: None,
            });
            let reset = super::UtcTimestamp::now() + time::Duration::hours(3);
            let mut switch = AccountSwitchState {
                request: Some(super::SwitchRequest {
                    incarnation: 1,
                    account_id: "used".into(),
                    reason: gwt_agent::AccountSwitchReason::RateLimit,
                    account_deleted: false,
                    selected: None,
                    probing: true,
                    read_failed: false,
                    refusal: Some(crate::SchedulerFailure::ProviderUsageLimit {
                        provider: "codex".into(),
                        resets_at: None,
                        evidence: None,
                    }),
                    no_other_account,
                    chosen: None,
                }),
                ..Default::default()
            };
            switch
                .attempts
                .record_limit("used", Some(reset), super::UtcTimestamp::now());
            state.account_switches.insert("pane".into(), switch);
            // The answer to a switch by hand that the limit overtook. It lists
            // an account that is billed by its API key, which no limit takes.
            state.input_jobs += 1;
            state.account_pool_probed(
                "pane",
                1,
                Ok(super::AccountPoolProbe {
                    asked_for: gwt_agent::AccountSwitchReason::Manual,
                    signed_in: vec!["used".into(), "billed-by-key".into()],
                    missing_model: None,
                    other_environments: Vec::new(),
                    other_tool_is_free: false,
                    task_is_over: false,
                }),
            );
            assert!(state.runtimes.contains_key("pane"));
            let waits = state.account_switches["pane"].request.as_ref().unwrap();
            assert_eq!(waits.selected, None);
            state.input_jobs += 1;
            state.account_pool_probed(
                "pane",
                1,
                Ok(super::AccountPoolProbe {
                    asked_for: gwt_agent::AccountSwitchReason::RateLimit,
                    signed_in: vec!["used".into()],
                    missing_model: None,
                    other_environments: Vec::new(),
                    other_tool_is_free,
                    task_is_over: false,
                }),
            );
            // The pane's own output may come first.
            let told = |wanted: fn(&OwnerMessage) -> bool| loop {
                let message = gwt_core::test_support::recv_event(&receiver, "the next step");
                if wanted(&message) {
                    break message;
                }
            };
            if other_tool_is_free && hook_status == Running && !held {
                // A tool can go on past its limit until its turn ends.
                assert!(!state.account_switches.contains_key("pane"));
                assert!(state.runtimes.contains_key("pane"));
                told(|message| matches!(message, OwnerMessage::MonitorFailureFinished { .. }));
            } else if other_tool_is_free {
                // The scheduler starts nothing for the task beside a pane that
                // lives, so this one ends and takes its limit along.
                assert!(!state.account_switches.contains_key("pane"));
                assert!(!state.runtimes.contains_key("pane"));
                let OwnerMessage::Closed {
                    runtime,
                    cause: CloseCause::DiagnosticExit,
                    result,
                    ..
                } = told(|message| matches!(message, OwnerMessage::Closed { .. }))
                else {
                    panic!("the living pane ends");
                };
                assert_eq!(result, Ok(()));
                assert!(runtime.pty.try_wait().unwrap().is_some());
                assert_eq!(
                    super::OwnerState::runtime_status(&runtime),
                    super::WindowProcessStatus::Stopped
                );
                assert!(matches!(
                    runtime.agent.as_ref().unwrap().monitor_terminal_failure.as_ref(),
                    Some((_, Some(crate::SchedulerFailure::ProviderUsageLimit { resets_at, .. })))
                        if *resets_at == Some(reset.to_rfc3339())
                ));
            } else if no_other_account {
                // Nothing takes the work over: the pane stays with its limit.
                assert!(!state.account_switches.contains_key("pane"));
                assert!(state.runtimes.contains_key("pane"));
                told(|message| matches!(message, OwnerMessage::MonitorFailureFinished { .. }));
            } else {
                assert!(state.account_switches["pane"].waiting_window.is_some());
                assert!(!state.runtimes.contains_key("pane"));
            }
        }
    }

    /// Nothing takes the work over while the project is stopping or off, so a
    /// pane at its limit must not end for it.
    #[test]
    fn a_project_that_is_off_has_no_other_tool_to_go_on_with() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let prefs = crate::scheduler_prefs_path_for_repo_path(root.path());
        for enabled in [true, false] {
            crate::mutate_scheduler_prefs(&prefs, |prefs| {
                prefs.enabled = enabled;
                prefs.execution_environments = vec![crate::ProjectExecutionEnvironment {
                    environment_id: "claude".into(),
                    tool: "claude".into(),
                    ..Default::default()
                }];
            })
            .unwrap();
            let tools = crate::load_scheduler_prefs(&prefs)
                .unwrap()
                .tools_for_issue(42);
            let free = tools
                .iter()
                .any(|(tool, reason)| tool != "codex" && reason.is_none());
            assert!(free, "{tools:?}");
            let free = |signed_out| {
                super::another_tool_can_start(root.path(), 42, "codex", |_| signed_out)
            };
            assert_eq!(free(false), enabled);
            assert!(
                !free(true),
                "nothing can start on a tool that is signed out"
            );
        }
    }

    #[test]
    fn a_person_chooses_among_three_accounts() {
        let to = |chosen| super::asked_for_by_hand(["a", "b", "c"].into_iter(), "a", chosen);
        assert_eq!(to(None), Some("b"));
        assert_eq!(to(Some("c")), Some("c"));
        // It was signed out, or the agent is on it by now.
        assert_eq!(to(Some("d")), None);
        assert_eq!(to(Some("a")), None);
    }

    /// An agent that goes on by itself is not moved for a limit it no longer
    /// waits for.
    #[test]
    fn an_agent_that_works_again_is_not_moved_for_its_limit() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (mut state, _receiver, _handle) = super::super::owner_fixture(root.path());
        let ask = |reason| AccountSwitchState {
            request: Some(super::SwitchRequest {
                incarnation: 1,
                account_id: "used".into(),
                reason,
                account_deleted: false,
                selected: None,
                probing: false,
                read_failed: false,
                refusal: None,
                no_other_account: false,
                chosen: None,
            }),
            ..Default::default()
        };
        for (reason, incarnation, stays) in [
            (gwt_agent::AccountSwitchReason::RateLimit, 1, false),
            (gwt_agent::AccountSwitchReason::RateLimit, 2, true),
            (gwt_agent::AccountSwitchReason::Manual, 1, true),
        ] {
            state.account_switches.insert("pane".into(), ask(reason));
            state.agent_works_again("pane", incarnation);
            assert_eq!(state.account_switches["pane"].request.is_some(), stays);
        }
        // Its account was deleted meanwhile, which is asked only once.
        let mut deleted = ask(gwt_agent::AccountSwitchReason::RateLimit);
        deleted.request.as_mut().unwrap().account_deleted = true;
        deleted.request.as_mut().unwrap().probing = true;
        state.account_switches.insert("pane".into(), deleted);
        state.agent_works_again("pane", 1);
        let request = state.account_switches["pane"].request.as_ref().unwrap();
        assert!(request.account_deleted && !request.probing);
        assert_eq!(request.reason, gwt_agent::AccountSwitchReason::Manual);
    }

    /// issue-monitor-autonomous-mode FR-175: what a person or the PM stopped
    /// stays stopped, also when it only waits for an account to free.
    #[cfg(unix)]
    #[test]
    fn a_task_stopped_while_it_waits_for_an_account_does_not_start_again() {
        use super::super::tests::unbound_fixture;
        for stopped_before_the_look in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
            let (snapshot, pane) = unbound_fixture(root.path());
            let (mut state, _receiver, _handle) = super::super::owner_fixture(root.path());
            let current = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
            state
                .install_pane("pane".into(), 1, pane, current.clone())
                .unwrap();
            let prefs = crate::scheduler_prefs_path_for_repo_path(root.path());
            crate::mutate_scheduler_prefs(&prefs, |prefs| {
                prefs.enabled = true;
                prefs.launched_issues = vec![crate::SchedulerLaunchedIssue {
                    issue_number: 42,
                    window_id: "pane".into(),
                }];
                prefs.launch_bindings.insert("pane".into(), 42);
            })
            .unwrap();
            let monitor = crate::SchedulerState::with_prefs(
                crate::SchedulerConfig::default(),
                crate::load_scheduler_prefs(&prefs).unwrap(),
            );
            let mut agent = scheduled_agent(&state, root.path(), &snapshot, current);
            agent.monitor_source = Some(
                crate::runtime_daemon_events::SchedulerAgentFailureSource::Bound {
                    issue_number: 42,
                    identity: monitor.launch_identity(42),
                },
            );
            let mut runtime = state.runtimes.remove("pane").unwrap();
            runtime.agent = Some(agent);
            state.account_switches.insert(
                "pane".into(),
                AccountSwitchState {
                    request: Some(super::SwitchRequest {
                        incarnation: 1,
                        account_id: "used".into(),
                        reason: gwt_agent::AccountSwitchReason::RateLimit,
                        account_deleted: false,
                        selected: None,
                        probing: true,
                        read_failed: false,
                        refusal: None,
                        no_other_account: false,
                        chosen: None,
                    }),
                    ..Default::default()
                },
            );
            state.account_switch_retired("pane", &runtime);
            let is_over = |state: &super::OwnerState| {
                let waiting = state.account_switches["pane"].scheduled.as_ref();
                waiting.expect("the task's launch").is_over()
            };
            assert_eq!(is_over(&state), Ok(false));
            let mut monitor = crate::SchedulerState::with_prefs(
                crate::SchedulerConfig::default(),
                crate::load_scheduler_prefs(&prefs).unwrap(),
            );
            // Turning the project off leaves its windows at work.
            let mut off = crate::SchedulerState::with_prefs(
                crate::SchedulerConfig::default(),
                monitor.prefs(),
            );
            off.set_enabled(false);
            crate::save_scheduler_prefs(&prefs, &off.prefs()).unwrap();
            assert!(!off.launch_identity(42).active);
            assert_eq!(is_over(&state), Ok(false));

            let target = crate::SchedulerStopTarget {
                issue_number: 42,
                claim_id: None,
                delivery_id: None,
                window_id: Some("pane".into()),
            };
            let stopped = monitor.stop_only(&target, "not now", "2026-12-27T08:00:00Z");
            assert!(matches!(
                stopped,
                crate::SchedulerStopOutcome::Stopped { .. }
            ));
            crate::save_scheduler_prefs(&prefs, &monitor.prefs()).unwrap();
            assert_eq!(is_over(&state), Ok(true));

            // An account frees. The second pass stops the task after the look.
            let mut events = state.events.subscribe();
            state.input_jobs += 1;
            state.account_pool_probed(
                "pane",
                1,
                Ok(super::AccountPoolProbe {
                    asked_for: gwt_agent::AccountSwitchReason::RateLimit,
                    signed_in: vec!["free".into()],
                    missing_model: None,
                    other_environments: Vec::new(),
                    other_tool_is_free: false,
                    task_is_over: stopped_before_the_look,
                }),
            );
            assert!(state.account_switches.is_empty());
            assert!(state.runtimes.is_empty() && state.pending.is_empty());
            let said = std::iter::from_fn(|| events.try_recv().ok()).any(|event| {
                matches!(event, super::OwnerEvent::Status { id, status, .. }
                    if id == "pane" && status == super::WindowProcessStatus::Stopped)
            });
            assert!(said, "its window says that it stopped");
        }
    }

    /// launch-resolver FR-024: the pane closed to go on with another account.
    /// When the start is refused, its window says so and waits for nothing.
    #[cfg(unix)]
    #[test]
    fn a_refused_move_leaves_its_reason_and_no_limit_on_the_window() {
        use super::super::tests::unbound_fixture;
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (snapshot, pane) = unbound_fixture(root.path());
        let (mut state, _receiver, _handle) = super::super::owner_fixture(root.path());
        let current = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        state
            .install_pane("pane".into(), 1, pane, current.clone())
            .unwrap();
        let mut runtime = state.runtimes.remove("pane").unwrap();
        runtime.agent = Some(scheduled_agent(&state, root.path(), &snapshot, current));
        state.account_switches.insert(
            "pane".into(),
            AccountSwitchState {
                request: Some(super::SwitchRequest {
                    incarnation: 1,
                    account_id: "used".into(),
                    reason: gwt_agent::AccountSwitchReason::RateLimit,
                    account_deleted: false,
                    selected: Some("free".into()),
                    probing: false,
                    read_failed: false,
                    refusal: None,
                    no_other_account: false,
                    chosen: None,
                }),
                ..Default::default()
            },
        );
        let mut events = state.events.subscribe();
        // Nobody has this project open, so nothing starts in it.
        state.account_switch_retired("pane", &runtime);
        assert!(state.account_switches.is_empty());
        let mut notice = None;
        let mut said = None;
        while let Ok(event) = events.try_recv() {
            match event {
                super::OwnerEvent::Notice { message, .. } => notice = Some(message),
                super::OwnerEvent::Status {
                    id, status, detail, ..
                } if id == "pane" => said = Some((status, detail)),
                _ => {}
            }
        }
        assert!(notice.is_some());
        assert_eq!(said, Some((super::WindowProcessStatus::Stopped, notice)));
    }

    /// launch-resolver FR-024: a limit can refuse the very first words, and those
    /// only name the file with the task.
    #[cfg(unix)]
    #[test]
    fn the_file_with_the_task_stays_until_the_agent_that_took_it_over_ends() {
        use super::super::tests::unbound_fixture;
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (snapshot, pane) = unbound_fixture(root.path());
        let (mut state, _receiver, _handle) = super::super::owner_fixture(root.path());
        let current = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        state
            .install_pane("pane".into(), 1, pane, current.clone())
            .unwrap();
        let mut runtime = state.runtimes.remove("pane").unwrap();
        runtime.agent = Some(scheduled_agent(&state, root.path(), &snapshot, current));
        let task = tempfile::NamedTempFile::new_in(root.path()).unwrap();
        let task = std::sync::Arc::new(task.into_temp_path());
        let file = task.to_path_buf();
        runtime._initial_prompt_file = Some(task);
        state.account_switches.insert(
            "pane".into(),
            AccountSwitchState {
                request: Some(super::SwitchRequest {
                    incarnation: 1,
                    account_id: "used".into(),
                    reason: gwt_agent::AccountSwitchReason::RateLimit,
                    account_deleted: false,
                    selected: None,
                    probing: false,
                    read_failed: false,
                    refusal: None,
                    no_other_account: false,
                    chosen: None,
                }),
                ..Default::default()
            },
        );
        state.account_switch_retired("pane", &runtime);
        // The first pane lets go of it.
        runtime._initial_prompt_file = None;
        assert!(file.exists(), "the next agent reads it");
        state.discard_account_switch("pane");
        assert!(!file.exists(), "nothing stays behind");
    }

    #[cfg(unix)]
    #[test]
    fn a_plan_whose_file_was_written_again_is_another_account_at_a_limit() {
        use super::super::tests::unbound_fixture;
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        crate::bypass_notice::accept_in_claude_code(root.path());
        let mut plans = Vec::new();
        crate::execution_environments::mutate(|store| {
            for _ in 0..2 {
                plans.push(store.add_pool_account("claude").unwrap());
            }
            Ok(())
        })
        .unwrap();
        let plan = r#"{"loggedIn":true,"authMethod":"claude.ai"}"#;
        let sign_in = |of: &crate::execution_environments::Account, file: &str| {
            let home = std::path::PathBuf::from(of.credential_home.as_deref().unwrap());
            std::fs::write(home.join(".credentials.json"), file).unwrap();
            // A key saved beside the plan, like one in the environment.
            let state = r#"{"oauthAccount":{},"primaryApiKey":"fixture"}"#;
            std::fs::write(home.join(".claude.json"), state).unwrap();
            home
        };
        for account in &plans {
            crate::account_homes::claude_said(&sign_in(account, "one"), plan);
        }
        let order = [plans[0].id.clone(), plans[1].id.clone()];
        crate::execution_environments::set_account_order(&order).unwrap();
        let (mut snapshot, pane) = unbound_fixture(root.path());
        snapshot.execution_account = Some(gwt_agent::ExecutionAccount {
            account_id: plans[0].id.clone(),
            env_key: "CLAUDE_CONFIG_DIR".into(),
            credential_home: plans[0].credential_home.clone(),
            owner_identity: None,
        });
        let (mut state, _receiver, _handle) = super::super::owner_fixture(root.path());
        let current = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        state
            .install_pane("pane".into(), 1, pane, current.clone())
            .unwrap();
        let mut agent = scheduled_agent(&state, root.path(), &snapshot, current);
        agent.active.agent_id = "claude".into();
        state.runtimes.get_mut("pane").unwrap().agent = Some(agent);
        let limit = crate::SchedulerFailure::ProviderUsageLimit {
            provider: "claude".into(),
            resets_at: None,
            evidence: None,
        };
        let no_other = |state: &mut super::OwnerState| {
            state.account_switches.clear();
            let _ = state.request_quota_account_switch("pane", &limit, super::UtcTimestamp::now());
            let request = state.account_switches["pane"].request.as_ref().unwrap();
            request.no_other_account
        };
        assert!(!no_other(&mut state), "both are plans");
        // Claude Code renewed the sign-in of the other one.
        let home = sign_in(&plans[1], "written again");
        assert!(!no_other(&mut state), "the look that follows asks first");
        // Once it is known to be billed by use, it is no other account.
        crate::account_homes::claude_said(
            &home,
            r#"{"loggedIn":true,"authMethod":"api_key","apiKeySource":"/login managed key"}"#,
        );
        assert!(no_other(&mut state));
    }

    /// launch-resolver FR-024: a sign-in that waits for the person's yes is no
    /// account to wait for.
    #[cfg(unix)]
    #[test]
    fn an_account_nobody_allowed_is_no_other_account_at_a_limit() {
        use super::super::tests::unbound_fixture;
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let codex = root.path().join(".codex");
        std::fs::create_dir_all(&codex).unwrap();
        let by_key = r#"{"auth_mode":"apikey","OPENAI_API_KEY":"fixture"}"#;
        std::fs::write(codex.join("auth.json"), by_key).unwrap();
        let (_, plan) = crate::execution_environments::mutate(|store| {
            store.register_account("codex").unwrap();
            store.add_pool_account("codex")
        })
        .unwrap();
        let home = plan.credential_home.clone();
        let signed_in = std::path::Path::new(home.as_deref().unwrap()).join("auth.json");
        std::fs::write(signed_in, r#"{"tokens":{"refresh_token":"fixture"}}"#).unwrap();

        let order = [plan.id.clone(), "codex".to_string()];
        crate::execution_environments::set_account_order(&order).unwrap();

        let (mut snapshot, pane) = unbound_fixture(root.path());
        snapshot.execution_account = Some(gwt_agent::ExecutionAccount {
            account_id: plan.id.clone(),
            env_key: "CODEX_HOME".into(),
            credential_home: home,
            owner_identity: None,
        });
        let (mut state, _receiver, _handle) = super::super::owner_fixture(root.path());
        let current = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        state
            .install_pane("pane".into(), 1, pane, current.clone())
            .unwrap();
        let mut agent = scheduled_agent(&state, root.path(), &snapshot, current);
        agent.active.agent_id = "codex".into();
        state.runtimes.get_mut("pane").unwrap().agent = Some(agent);
        let limit = crate::SchedulerFailure::ProviderUsageLimit {
            provider: "codex".into(),
            resets_at: None,
            evidence: None,
        };
        for allowed in [false, true] {
            if allowed {
                crate::execution_environments::set_account_used("codex", true).unwrap();
            }
            state.account_switches.clear();
            let _ = state.request_quota_account_switch("pane", &limit, super::UtcTimestamp::now());
            let request = state.account_switches["pane"].request.as_ref().unwrap();
            assert_eq!(request.no_other_account, !allowed);
        }

        // A gwt that started again opened the seat with its first words, and
        // no launch of the scheduler. They were refused, and it goes on later.
        let runtime = state.runtimes.get_mut("pane").unwrap();
        let agent = runtime.agent.as_mut().unwrap();
        agent.feedback = None;
        agent.snapshot.launch_route = gwt_agent::LaunchRoute::Autonomous;
        agent.snapshot.linked_issue_number = Some(42);
        state.account_switches.clear();
        assert!(state.request_quota_account_switch("pane", &limit, super::UtcTimestamp::now()));
        let replay = state.account_switches["pane"].replay.as_deref();
        assert_eq!(replay, Some("Please continue the work.\r"));

        // The limit comes before the turn ends after which it was to move: it
        // still goes to the account the person chose, not to the next one.
        state.account_switches.clear();
        state
            .request_account_switch("pane", 1, None, Some("chosen".into()))
            .unwrap();
        assert!(state.request_quota_account_switch("pane", &limit, super::UtcTimestamp::now()));
        state.runtimes.get_mut("pane").unwrap().hook_status =
            Some(super::WindowProcessStatus::Idle);
        state.input_jobs += 1;
        let pool = super::AccountPoolProbe {
            asked_for: gwt_agent::AccountSwitchReason::RateLimit,
            signed_in: vec![plan.id.clone(), "next".into(), "chosen".into()],
            missing_model: None,
            other_environments: Vec::new(),
            other_tool_is_free: false,
            task_is_over: false,
        };
        state.account_pool_probed("pane", 1, Ok(pool));
        let request = state.account_switches["pane"].request.as_ref().unwrap();
        assert_eq!(request.selected.as_deref(), Some("chosen"));
    }

    /// agent-interruption-lifecycle FR-084: a limit opens its menu a moment
    /// before the tool tells of it. What a person sends right then goes to the
    /// next account, and never into the menu.
    #[cfg(unix)]
    #[test]
    fn words_sent_into_the_menu_of_a_limit_go_to_the_next_account() {
        use super::super::super::events::{OwnerCommand, OwnerReply, QUESTION_ON_SCREEN};
        use super::super::tests::unbound_fixture;
        use super::super::OwnerMessage;
        use super::{InputCapture, Instant, UtcTimestamp, GO_ON};
        use gwt_terminal::pty::CREDITS_ARE_ASKED_FOR;
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let codex = root.path().join(".codex");
        std::fs::create_dir_all(&codex).unwrap();
        let tokens = r#"{"tokens":{"refresh_token":"fixture"}}"#;
        std::fs::write(codex.join("auth.json"), tokens).unwrap();
        let (_, plan) = crate::execution_environments::mutate(|store| {
            store.register_account("codex").unwrap();
            store.add_pool_account("codex")
        })
        .unwrap();
        let home = plan.credential_home.clone();
        let signed_in = std::path::Path::new(home.as_deref().unwrap()).join("auth.json");
        std::fs::write(signed_in, tokens).unwrap();
        crate::execution_environments::set_account_used("codex", true).unwrap();

        let (mut snapshot, pane) = unbound_fixture(root.path());
        snapshot.execution_account = Some(gwt_agent::ExecutionAccount {
            account_id: plan.id.clone(),
            env_key: "CODEX_HOME".into(),
            credential_home: home,
            owner_identity: None,
        });
        let (mut state, receiver, _handle) = super::super::owner_fixture(root.path());
        let current = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        state
            .install_pane("pane".into(), 1, pane, current.clone())
            .unwrap();
        state.register_owner_writer("pane").unwrap();
        let mut agent = scheduled_agent(&state, root.path(), &snapshot, current);
        agent.active.agent_id = "codex".into();
        agent.feedback = None;
        state.runtimes.get_mut("pane").unwrap().agent = Some(agent);
        let limit = crate::SchedulerFailure::ProviderUsageLimit {
            provider: "codex".into(),
            resets_at: None,
            evidence: None,
        };
        // As the terminal refuses it, once the write was on its way.
        let refuse = |state: &mut super::OwnerState, text: &str, error: &str| {
            let (reply, answer) = tokio::sync::oneshot::channel::<OwnerReply>();
            state.account_input_started("pane", 1);
            let input = InputCapture {
                id: "pane".into(),
                incarnation: 1,
                bytes: text.as_bytes().to_vec(),
                typed: true,
                started: Instant::now(),
                began: false,
            };
            state.finish_input(reply, Err(error.into()), Some(input));
            answer
        };

        // The menu opens between the words and their Enter. The agent did not
        // get them, so they go on as if the menu had been there before.
        const ASKED: &str = "What is left to do?";
        let (reply, mut asked) = tokio::sync::oneshot::channel::<OwnerReply>();
        let request = super::super::super::events::OwnerRequest {
            command: OwnerCommand::SendInput {
                id: "pane".into(),
                incarnation: 1,
                text: format!("{ASKED}\r"),
            },
            project_key: state.project_key.clone(),
        };
        state.request(request, reply);
        let screen = state.runtimes["pane"].pane.clone();
        // test-hygiene: allow-wall-clock-deadline Hang guard only; the echo of the terminal ends the loop.
        let deadline = Instant::now() + gwt_core::deadline_budget::HANG_GUARD;
        loop {
            let mut pane = screen.lock().unwrap();
            if pane.screen().contents().contains(ASKED) {
                pane.process_bytes("\x1b[2J\x1b[HWhat do you want to do?\r\n\r\n❯ 1. Stop and wait for limit to reset\r\n  2. Add funds to continue with usage credits\r\n\r\nEnter to confirm".as_bytes());
                break;
            }
            drop(pane);
            // test-hygiene: allow-wall-clock-deadline Hang guard only; the echo of the terminal ends the loop.
            assert!(Instant::now() < deadline, "the terminal shows the words");
            std::thread::yield_now();
        }
        loop {
            let message = gwt_core::test_support::recv_event(&receiver, "the write ends");
            if let OwnerMessage::InputWritten {
                reply,
                result,
                input,
            } = message
            {
                state.input_jobs -= 1;
                assert!(result.is_err(), "Enter is not for the menu");
                state.finish_input(reply, result, input);
                break;
            }
        }
        assert!(asked.try_recv().is_err(), "it waits for the limit");
        assert!(state.request_quota_account_switch("pane", &limit, UtcTimestamp::now()));
        assert_eq!(asked.try_recv().unwrap().unwrap()["ok"], true);
        let replay = |state: &super::OwnerState| state.account_switches["pane"].replay.clone();
        assert_eq!(replay(&state).as_deref(), Some(ASKED));
        state.account_switches.clear();
        screen.lock().unwrap().process_bytes(b"\x1b[2J\x1b[H");

        // The words come first and the limit right after: nobody is told that
        // they were refused, and nothing holds the move back.
        let mut first = refuse(&mut state, "How far is it?\r", CREDITS_ARE_ASKED_FOR);
        assert!(first.try_recv().is_err(), "it waits for the limit");
        assert!(state
            .next_account_switch_deadline(Instant::now(), UtcTimestamp::now())
            .is_some());
        assert!(state
            .account_switches
            .get("pane")
            .is_none_or(|switch| switch.input_writes == 0));
        assert!(state.request_quota_account_switch("pane", &limit, UtcTimestamp::now()));
        assert_eq!(first.try_recv().unwrap().unwrap()["ok"], true);
        assert_eq!(replay(&state).as_deref(), Some("How far is it?"));

        // The limit is known by now, and any menu is the one of it.
        let mut second = refuse(&mut state, "And the tests?\r", QUESTION_ON_SCREEN);
        assert_eq!(second.try_recv().unwrap().unwrap()["ok"], true);
        assert_eq!(
            replay(&state).as_deref(),
            Some("How far is it?\n\nAnd the tests?")
        );

        // What gwt itself goes on with gives way to the words of a person.
        state.account_switches.get_mut("pane").unwrap().replay = Some(GO_ON.into());
        let mut third = refuse(&mut state, "Stop here.\r", CREDITS_ARE_ASKED_FOR);
        assert_eq!(third.try_recv().unwrap().unwrap()["ok"], true);
        assert_eq!(replay(&state).as_deref(), Some("Stop here."));

        // Without a submit nothing was asked, so it is refused as before.
        let mut draft = refuse(&mut state, "a draft", CREDITS_ARE_ASKED_FOR);
        assert!(draft.try_recv().unwrap().is_err());

        // No other account can go on: the menu is the person's to answer.
        let request = state.account_switches.get_mut("pane").unwrap();
        request.request.as_mut().unwrap().no_other_account = true;
        let mut alone = refuse(&mut state, "Go on.\r", CREDITS_ARE_ASKED_FOR);
        assert!(alone.try_recv().is_err());
        let until = state.words_at_a_menu[0].until;
        state.settle_words_at_a_menu(until);
        assert_eq!(
            alone.try_recv().unwrap().unwrap_err(),
            CREDITS_ARE_ASKED_FOR
        );

        // A menu that no limit follows, and a question of another kind.
        state.account_switches.clear();
        let mut menu = refuse(&mut state, "Go on.\r", CREDITS_ARE_ASKED_FOR);
        let until = state.words_at_a_menu[0].until;
        state.settle_words_at_a_menu(until - std::time::Duration::from_secs(1));
        assert!(menu.try_recv().is_err());
        state.settle_words_at_a_menu(until);
        assert!(menu.try_recv().unwrap().is_err());
        let mut question = refuse(&mut state, "Go on.\r", QUESTION_ON_SCREEN);
        assert_eq!(
            question.try_recv().unwrap().unwrap_err(),
            QUESTION_ON_SCREEN
        );
        assert!(state.words_at_a_menu.is_empty());
    }

    /// launch-resolver FR-024, on the second account: the pane that goes on
    /// there still belongs to the task, and one that waits for an account does
    /// not wait on once another tool is free.
    #[cfg(unix)]
    #[test]
    fn a_task_keeps_its_scheduler_over_a_change_of_account() {
        use super::super::tests::unbound_fixture;
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (snapshot, pane) = unbound_fixture(root.path());
        let (mut state, receiver, _handle) = super::super::owner_fixture(root.path());
        let current = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        state
            .install_pane("pane".into(), 1, pane, current.clone())
            .unwrap();
        let mut agent = scheduled_agent(&state, root.path(), &snapshot, current.clone());
        let monitor = crate::SchedulerState::with_prefs(
            crate::SchedulerConfig::default(),
            crate::SchedulerPrefs::default(),
        );
        agent.monitor_source = Some(
            crate::runtime_daemon_events::SchedulerAgentFailureSource::Bound {
                issue_number: 42,
                identity: monitor.launch_identity(42),
            },
        );
        state.runtimes.get_mut("pane").unwrap().agent = Some(agent);
        let limit = || super::SwitchRequest {
            incarnation: 1,
            account_id: "used".into(),
            reason: gwt_agent::AccountSwitchReason::RateLimit,
            account_deleted: false,
            selected: None,
            probing: true,
            read_failed: false,
            refusal: Some(crate::SchedulerFailure::ProviderUsageLimit {
                provider: "codex".into(),
                resets_at: None,
                evidence: None,
            }),
            no_other_account: false,
            chosen: None,
        };
        let retire = |state: &mut super::OwnerState| {
            state.account_switches.insert(
                "pane".into(),
                AccountSwitchState {
                    request: Some(limit()),
                    ..Default::default()
                },
            );
            let stopped = state.runtimes.remove("pane").unwrap();
            state.account_switch_retired("pane", &stopped);
            stopped
        };
        let mut resumed = retire(&mut state);

        // The same pane, resumed with another account.
        let agent = resumed.agent.as_mut().unwrap();
        agent.feedback = None;
        agent.monitor_owner = None;
        agent.monitor_source = None;
        state.runtimes.insert("pane".into(), resumed);
        assert!(state.monitor_launch("pane").is_none());
        state.carry_scheduled_launch("pane");
        let carried = state.monitor_launch("pane").expect("the task's launch");
        assert_eq!(
            carried.feedback.scheduler_launch_binding_issue_number(),
            Some(42)
        );
        assert!(carried.source.is_some());

        // Its new account is at the limit too: the stopped pane waits, and goes
        // on in another tool as soon as one is free.
        let stopped = retire(&mut state);
        let probe = |state: &mut super::OwnerState, other_tool_is_free| {
            state.input_jobs += 1;
            state.account_pool_probed(
                "pane",
                1,
                Ok(super::AccountPoolProbe {
                    asked_for: gwt_agent::AccountSwitchReason::RateLimit,
                    signed_in: Vec::new(),
                    missing_model: None,
                    other_environments: Vec::new(),
                    other_tool_is_free,
                    task_is_over: false,
                }),
            );
        };
        probe(&mut state, false);
        assert!(state.account_switches["pane"].retired.is_some());
        assert_eq!(state.input_jobs, 0);
        probe(&mut state, true);
        assert!(!state.account_switches.contains_key("pane"));
        assert_eq!(state.input_jobs, 1, "the scheduler is being told");
        assert!(matches!(
            gwt_core::test_support::recv_event(&receiver, "the scheduler was told"),
            super::super::OwnerMessage::MonitorFailureFinished { id, .. } if id == "pane"
        ));
        drop(stopped);
    }

    #[test]
    fn the_tool_is_held_until_its_first_account_has_room() {
        let refused = |at: Option<&str>| crate::SchedulerFailure::ProviderUsageLimit {
            provider: "codex".into(),
            resets_at: at.map(str::to_owned),
            evidence: None,
        };
        let first: super::UtcTimestamp = "2026-12-26T05:00:00Z".parse().unwrap();
        assert_eq!(
            super::until_first_reset(refused(Some("2026-12-30T00:00:00Z")), Some(first)),
            refused(Some(&first.to_rfc3339()))
        );
        assert_eq!(super::until_first_reset(refused(None), None), refused(None));
    }

    #[test]
    fn a_failed_read_of_the_accounts_is_tried_again() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (mut state, _receiver, _handle) = super::super::owner_fixture(root.path());
        let mut events = state.events.subscribe();
        state.account_switches.insert(
            "pane".into(),
            AccountSwitchState {
                request: Some(super::SwitchRequest {
                    incarnation: 1,
                    account_id: "used".into(),
                    reason: gwt_agent::AccountSwitchReason::RateLimit,
                    account_deleted: false,
                    selected: None,
                    probing: true,
                    read_failed: false,
                    refusal: None,
                    no_other_account: false,
                    chosen: None,
                }),
                retired: Some(super::RetiredAccountPane {
                    source: gwt_agent::Session::new(
                        root.path(),
                        "work",
                        gwt_agent::AgentId::ClaudeCode,
                    ),
                    cols: 80,
                    rows: 24,
                }),
                ..Default::default()
            },
        );
        for attempt in 0..2 {
            state.input_jobs += 1;
            let before = super::UtcTimestamp::now();
            state.account_pool_probed("pane", 1, Err(std::io::Error::other("busy")));
            let next = state.account_switches["pane"].next_check;
            assert!(
                next.is_some_and(|at| at >= before + time::Duration::minutes(1)),
                "the stopped pane would never be opened again"
            );
            assert!(state
                .next_account_switch_deadline(Instant::now(), super::UtcTimestamp::now())
                .is_some());
            // Said once, however often it fails.
            assert_eq!(events.try_recv().is_ok(), attempt == 0);
        }
    }

    /// gwt was killed and started again, and this process lived on.
    #[test]
    fn a_conversation_opened_again_goes_on_with_what_waited_for_an_account() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (mut state, _receiver, _handle) = super::super::owner_fixture(root.path());
        let source = gwt_agent::Session::new(root.path(), "work", gwt_agent::AgentId::ClaudeCode);
        let session = source.id.clone();
        state.account_switches.insert(
            "waits".into(),
            AccountSwitchState {
                replay: Some("go on\n\nin English".into()),
                replay_ends_with: Some("in English".into()),
                retired: Some(super::RetiredAccountPane {
                    source,
                    cols: 80,
                    rows: 24,
                }),
                ..Default::default()
            },
        );
        state.go_on_with_opened_conversation("another", "opened", 7);
        assert!(state.account_switches["waits"].retired.is_some());
        state.go_on_with_opened_conversation(&session, "opened", 7);
        assert!(!state.account_switches.contains_key("waits"));
        assert!(state.stands_at_a_limit("opened"));
        let opened = state.account_switches.get_mut("opened").unwrap();
        // What was asked last is not asked twice.
        opened.input.submitted = Some("in English".into());
        opened.hold_what_was_asked_next();
        assert_eq!(
            opened.take_replay(7).as_deref(),
            Some("go on\n\nin English")
        );
    }

    #[test]
    fn replay_uses_the_last_submitted_turn_and_disarms_ambiguous_edits() {
        let mut input = SubmittedInput::default();
        input.observe("こんにちは".as_bytes());
        input.observe(b"\r");
        input.observe(b"unfinished");
        assert_eq!(input.submitted.as_deref(), Some("こんにちは"));
        input.observe(b"\x1b[A\r");
        assert_eq!(input.submitted, None);
        input.observe(b"\x1b[200~line 1\nline 2\x1b[201~\r");
        assert_eq!(input.submitted.as_deref(), Some("line 1\nline 2"));
    }

    /// A person's question that met the limit gets to the next account, also
    /// while gwt holds the terminal to wake the Project Manager.
    #[cfg(unix)]
    #[test]
    fn a_question_is_given_again_until_it_reaches_the_terminal() {
        use super::super::tests::unbound_fixture;
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (_, pane) = unbound_fixture(root.path());
        let pty = pane.shared_pty();
        let (mut state, receiver, _handle) = super::super::owner_fixture(root.path());
        let current = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        state.install_pane("pane".into(), 1, pane, current).unwrap();
        state.register_owner_writer("pane").unwrap();
        const QUESTION: &str = "How is this project doing?";
        let waiting = AccountSwitchState {
            replay: Some(QUESTION.into()),
            replay_incarnation: Some(1),
            ..Default::default()
        };
        state.account_switches.insert("pane".into(), waiting);
        let waits = |state: &OwnerState| {
            let switch = &state.account_switches["pane"];
            (switch.replay_incarnation == Some(1))
                .then(|| switch.replay.as_deref().unwrap().trim_end().to_owned())
        };
        let written = |state: &mut OwnerState| loop {
            // test-hygiene: allow-wall-clock-deadline Hang guard only; the write's own message ends the loop.
            let message = receiver.recv_timeout(gwt_core::deadline_budget::HANG_GUARD);
            let message = message.expect("the write ends");
            if let super::super::OwnerMessage::InputWritten { result, input, .. } = message {
                state.input_jobs -= 1;
                let input = input.unwrap();
                assert_eq!(input.began, result.is_ok());
                state.account_input_written(input, result.is_ok());
                return result.is_ok();
            }
        };

        // gwt prepares a wake, and gives it up without a word.
        let wake = pty.reserve_input_transaction().unwrap();
        state.replay_account_input("pane", 1);
        assert_eq!(waits(&state), None, "it is on its way");
        assert!(!written(&mut state), "the terminal is taken");
        assert_eq!(waits(&state).as_deref(), Some(QUESTION));
        assert!(state
            .next_account_switch_deadline(Instant::now(), super::UtcTimestamp::now())
            .is_some());
        drop(wake);

        // The limit of this account opens between the words and Enter. The agent
        // did not get them, so they still wait, and come once.
        let mut told = state.events.subscribe();
        let notices = |told: &mut tokio::sync::broadcast::Receiver<super::OwnerEvent>| {
            std::iter::from_fn(|| told.try_recv().ok())
                .filter_map(|event| match event {
                    super::OwnerEvent::Notice { message, .. } => Some(message),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let screen = state.runtimes["pane"].pane.clone();
        state.replay_account_input("pane", 1);
        // test-hygiene: allow-wall-clock-deadline Hang guard only; the echo of the terminal ends the loop.
        let deadline = Instant::now() + gwt_core::deadline_budget::HANG_GUARD;
        loop {
            let mut pane = screen.lock().unwrap();
            if pane.screen().contents().contains(QUESTION) {
                pane.process_bytes("\x1b[2J\x1b[HWhat do you want to do?\r\n\r\n❯ 1. Stop and wait for limit to reset\r\n  2. Upgrade your plan\r\n\r\nEnter to confirm".as_bytes());
                break;
            }
            drop(pane);
            // test-hygiene: allow-wall-clock-deadline Hang guard only; the echo of the terminal ends the loop.
            assert!(Instant::now() < deadline, "the terminal shows the words");
            std::thread::yield_now();
        }
        assert!(!written(&mut state), "Enter is not for the menu");
        assert_eq!(waits(&state).as_deref(), Some(QUESTION));
        assert_eq!(notices(&mut told), Vec::<String>::new());
        let border = "─".repeat(40);
        let line =
            format!("\x1b[2J\x1b[H{border}\r\n❯ {QUESTION}\r\n{border}\r\n  ? for shortcuts");
        screen.lock().unwrap().process_bytes(line.as_bytes());

        state.replay_account_input("pane", 1);
        assert!(written(&mut state));
        assert_eq!(waits(&state), None, "it is given once");

        let again = |state: &mut OwnerState| {
            let switch = state.account_switches.get_mut("pane").unwrap();
            (switch.replay, switch.replay_incarnation) = (Some(QUESTION.into()), Some(1));
        };
        // The write fails after the agent may have read it: it comes only once.
        again(&mut state);
        let switch = state.account_switches.get_mut("pane").unwrap();
        let text = switch.take_replay(1).unwrap();
        switch.replay_sent = Some((1, text.clone(), false));
        let input = InputCapture {
            id: "pane".into(),
            incarnation: 1,
            bytes: text.into_bytes(),
            typed: true,
            started: Instant::now(),
            began: true,
        };
        state.account_input_written(input, false);
        assert_eq!(waits(&state), None);
        assert_eq!(notices(&mut told), [super::REPLAY_IN_DOUBT]);

        // The pane itself is not there yet.
        again(&mut state);
        state.pty_writers.write().unwrap().remove("pane");
        state.replay_account_input("pane", 1);
        assert_eq!(waits(&state).as_deref(), Some(QUESTION));
    }

    /// The new conversation of a Project Manager starts with words of its own. A
    /// question typed before their turn began would share it, and gwt would not
    /// know that a person asked it.
    #[cfg(unix)]
    #[test]
    fn a_question_waits_until_the_first_turn_of_a_new_conversation_began() {
        use super::super::tests::unbound_fixture;
        use super::StartTurn;
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (_, pane) = unbound_fixture(root.path());
        let (mut state, _receiver, _handle) = super::super::owner_fixture(root.path());
        let current = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        state.install_pane("pane".into(), 1, pane, current).unwrap();
        state.register_owner_writer("pane").unwrap();
        let ask = |state: &mut OwnerState| {
            let waiting = AccountSwitchState {
                replay: Some("How is this project doing?".into()),
                replay_incarnation: Some(1),
                start_turn: StartTurn::ToCome,
                ..Default::default()
            };
            state.account_switches.insert("pane".into(), waiting);
            state.replay_account_input("pane", 1);
        };
        let given = |state: &OwnerState| state.account_switches["pane"].replay_sent.is_some();

        ask(&mut state);
        assert!(!given(&state), "the first turn is still to come");
        let now = Instant::now();
        let again = state
            .next_account_switch_deadline(now, super::UtcTimestamp::now())
            .expect("it is looked at again");
        assert!(again <= now + super::START_TURN_WAIT);
        state.account_turn_was_heard("pane");
        state.replay_account_input("pane", 1);
        assert!(given(&state), "that turn began");

        // No hook tells of the first turn.
        ask(&mut state);
        assert!(!given(&state));
        state.account_switches.get_mut("pane").unwrap().replay_due = Some(now);
        state.replay_account_input("pane", 1);
        assert!(given(&state), "it does not wait for ever");
    }

    #[test]
    fn only_the_first_turn_of_a_new_conversation_takes_a_question_while_it_runs() {
        use super::{StartTurn, WindowProcessStatus as Status};
        let replays = |start_turn, status| {
            let state = AccountSwitchState {
                start_turn,
                ..Default::default()
            };
            state.replays_to(status)
        };
        for start_turn in [StartTurn::NoWords, StartTurn::ToCome, StartTurn::Heard] {
            assert!(replays(start_turn, Status::Idle));
            assert!(
                !replays(start_turn, Status::Waiting),
                "a question to the person is open"
            );
        }
        assert!(replays(StartTurn::Heard, Status::Running));
        assert!(!replays(StartTurn::NoWords, Status::Running));
        assert!(!replays(StartTurn::ToCome, Status::Running));
    }

    /// The state of a pane that its account refused.
    fn limited(replay: Option<&str>) -> AccountSwitchState {
        AccountSwitchState {
            request: Some(super::SwitchRequest {
                incarnation: 1,
                account_id: "one".into(),
                reason: super::AccountSwitchReason::RateLimit,
                account_deleted: false,
                selected: None,
                probing: false,
                read_failed: false,
                refusal: None,
                no_other_account: false,
                chosen: None,
            }),
            replay: replay.map(str::to_owned),
            ..Default::default()
        }
    }

    #[test]
    fn what_a_person_asks_next_waits_with_the_question_before() {
        let after = |replay: Option<&str>, inputs: &[(&[u8], InputBy)]| {
            let mut state = limited(replay);
            for (bytes, by) in inputs {
                state.record_input(1, bytes, *by, Instant::now());
            }
            state.replay
        };
        let (first, next): (&[u8], &[u8]) = (b"one?\r", b"two?\r");
        let both = Some("one?\n\ntwo?".to_string());
        assert_eq!(
            after(None, &[(first, InputBy::Text), (next, InputBy::Text)]),
            both
        );
        assert_eq!(
            after(
                Some("one?\r"),
                &[(b"two", InputBy::Keys), (b"?\r", InputBy::Keys)]
            ),
            both
        );
        // The same question, and a wake by gwt, add nothing.
        let one = Some("one?".to_string());
        assert_eq!(after(Some("one?"), &[(first, InputBy::Text)]), one);
        assert_eq!(
            after(
                None,
                &[
                    (first, InputBy::Text),
                    (next, InputBy::Text),
                    (next, InputBy::Text)
                ]
            ),
            both
        );
        // Another question that the one before happens to end with.
        assert_eq!(
            after(Some("one? two?"), &[(next, InputBy::Text)]).as_deref(),
            Some("one? two?\n\ntwo?")
        );
        assert_eq!(after(Some("one?"), &[(b"wake\r", InputBy::Wake)]), one);
        assert_eq!(
            after(Some(super::GO_ON), &[(first, InputBy::Text)]).as_deref(),
            Some(super::GO_ON)
        );
    }

    /// A wake was refused, and waits for an account. Behind it, the question of
    /// a person read as words of gwt, and nobody answered it.
    #[test]
    fn a_question_takes_the_place_of_a_wake_that_waits() {
        let mut state = limited(None);
        let mut tell = |text: &[u8], by| {
            state.record_input(1, text, by, Instant::now());
            state.replay.clone()
        };
        assert_eq!(tell(b"wake\r", InputBy::Wake).as_deref(), Some("wake"));
        assert_eq!(tell(b"again\r", InputBy::Wake).as_deref(), Some("wake"));
        assert_eq!(tell(b"one?\r", InputBy::Text).as_deref(), Some("one?"));
        assert_eq!(tell(b"wake\r", InputBy::Wake).as_deref(), Some("one?"));
        let both = tell(b"two?\r", InputBy::Text);
        assert_eq!(both.as_deref(), Some("one?\n\ntwo?"));

        // The next account refused the wake too, before the agent there got it,
        // and the person had asked at its first screen.
        let mut state = AccountSwitchState {
            replay: Some("wake".into()),
            replay_wakes: true,
            replay_incarnation: Some(2),
            ..Default::default()
        };
        state.record_input(2, b"one?\r", InputBy::Text, Instant::now());
        assert_eq!(state.replay.as_deref(), Some("wake"), "it may still come");
        state.hold_what_was_asked_next();
        assert_eq!(state.replay.as_deref(), Some("one?"));
    }

    /// The person asks the agent on the next account while it reads its first
    /// words. Then gwt types there what waited, and that account refuses it too.
    #[test]
    fn a_replay_does_not_take_the_place_of_what_was_asked_while_it_waited() {
        let after = |refused: &str, wakes, asked: Option<&[u8]>, limit_first| {
            let mut state = AccountSwitchState {
                replay: Some(refused.into()),
                replay_wakes: wakes,
                replay_incarnation: Some(2),
                ..Default::default()
            };
            state.input.submitted = Some(refused.into());
            state.input.by_gwt = wakes;
            if let Some(asked) = asked {
                state.record_input(2, asked, InputBy::Text, Instant::now());
            }
            let typed = format!("{}\r", state.take_replay(2).unwrap());
            state.replay_sent = Some((2, typed.clone(), wakes));
            if limit_first {
                state.request = limited(None).request;
                state.replay = state.input.submitted.clone();
                state.replay_wakes = state.input.by_gwt;
            }
            let by = state.end_replay(2, typed.as_bytes(), true, Instant::now());
            state.record_input(2, typed.as_bytes(), by.unwrap(), Instant::now());
            assert!(!limit_first || state.replay == state.input.submitted);
            (state.input.submitted.unwrap(), state.input.by_gwt)
        };
        let asked: Option<&[u8]> = Some(b"two?\r");
        for limit_first in [false, true] {
            let is = |refused, wakes, asked| after(refused, wakes, asked, limit_first);
            assert_eq!(is("wake", true, None), ("wake".into(), true));
            assert_eq!(is("wake", true, asked), ("two?".into(), false));
            assert_eq!(is("one?", false, None), ("one?".into(), false));
            assert_eq!(is("one?", false, asked), ("one?\n\ntwo?".into(), false));
        }
    }

    /// Both wait behind the turn that runs, so its refusal takes both.
    #[test]
    fn two_questions_that_nobody_read_both_go_on() {
        for start in [super::StartTurn::ToCome, super::StartTurn::Heard] {
            let began = Instant::now();
            let mut state = AccountSwitchState {
                start_turn: start,
                start_turn_until: began.checked_add(super::START_TURN_WAIT),
                ..Default::default()
            };
            if start == super::StartTurn::Heard {
                state.prompt_was_heard();
            }
            for (bytes, by) in [
                (b"one?\r".as_slice(), InputBy::Text),
                (b"two?\r", InputBy::Keys),
                (b"two?\r", InputBy::Text),
            ] {
                state.record_input(1, bytes, by, Instant::now());
            }
            assert_eq!(state.input.submitted.as_deref(), Some("one?\n\ntwo?"));
            // They are the turn after it. What was read is not asked again.
            state.mark_turn_completed(Instant::now());
            assert_eq!(state.input.submitted.as_deref(), Some("one?\n\ntwo?"));
            state.tool_ended();
            state.record_input(1, b"three?\r", InputBy::Text, Instant::now());
            assert_eq!(state.input.submitted.as_deref(), Some("three?"));
        }
    }

    /// The refusal of a turn takes the question of that turn, and the one behind.
    #[test]
    fn the_question_of_the_refused_turn_goes_on_with_the_one_behind_it() {
        let asked = |hear: fn(&mut AccountSwitchState)| {
            let mut state = AccountSwitchState::default();
            state.record_input(1, b"one?\r", InputBy::Text, Instant::now());
            state.prompt_was_heard();
            state.record_input(1, b"two?\r", InputBy::Text, Instant::now());
            hear(&mut state);
            state.input.all_of_one_turn();
            state.input.submitted
        };
        assert_eq!(asked(|_| ()).as_deref(), Some("one?\n\ntwo?"));
        // It was read after a tool, so the same turn answers both.
        let read = asked(AccountSwitchState::tool_ended);
        assert_eq!(read.as_deref(), Some("one?\n\ntwo?"));
        // The first was answered, or cut off by the person.
        let answered = asked(|state| state.mark_turn_completed(Instant::now()));
        assert_eq!(answered.as_deref(), Some("two?"));
        let cut_off = asked(AccountSwitchState::forget_what_was_cut_off);
        assert_eq!(cut_off.as_deref(), Some("two?"));
        let both = |state: &mut AccountSwitchState| {
            state.tool_ended();
            state.mark_turn_completed(Instant::now());
        };
        assert_eq!(asked(both), None);
    }

    /// Without a hook nobody knows when a turn is over, so only the last goes on.
    #[test]
    fn questions_do_not_pile_up_where_no_hook_tells_of_a_turn() {
        let mut state = AccountSwitchState {
            start_turn: super::StartTurn::ToCome,
            start_turn_until: Some(Instant::now()),
            ..Default::default()
        };
        for bytes in [b"one?\r".as_slice(), b"two?\r", b"three?\r"] {
            state.record_input(1, bytes, InputBy::Text, Instant::now());
        }
        state.input.all_of_one_turn();
        assert_eq!(state.input.submitted.as_deref(), Some("three?"));
    }

    /// The limit can be told while the replay is still on its way. What waited
    /// before it, and what was asked meanwhile, both go on.
    #[test]
    fn a_replay_that_got_nowhere_as_the_limit_came_is_kept() {
        let after = |sent: &str, wakes: bool, waits: Option<&str>, waits_wakes: bool| {
            let mut state = AccountSwitchState {
                replay_sent: Some((2, sent.into(), wakes)),
                replay: waits.map(Into::into),
                replay_wakes: waits_wakes,
                ..Default::default()
            };
            state.end_replay(2, sent.as_bytes(), false, Instant::now());
            let text = state
                .replay
                .as_deref()
                .map(|text| text.trim_end().to_string());
            (text.unwrap(), state.replay_wakes, state.wake_made_room)
        };
        let both = ("one?\n\ntwo?".to_string(), false, false);
        assert_eq!(after("one?\n\ntwo?\r", false, None, false), both);
        assert_eq!(after("one?\n\ntwo?\r", false, Some("two?"), false), both);
        assert_eq!(after("one?\r", false, Some("two?"), false), both);
        assert_eq!(after("one?\r", false, Some("one?\n\ntwo?"), false), both);
        let one = ("one?".to_string(), false, false);
        assert_eq!(after("one?\r", false, Some(super::GO_ON), false), one);
        let one = ("one?".to_string(), false, true);
        assert_eq!(after("one?\r", false, Some("wake"), true), one);
        assert_eq!(after("wake\r", true, Some("one?"), false), one);
    }

    /// Keys whose text gwt cannot tell do not take away what waits before them.
    #[test]
    fn keys_that_gwt_cannot_read_leave_the_question_before() {
        let mut state = AccountSwitchState::default();
        state.prompt_was_heard();
        state.record_input(1, b"one?\r", InputBy::Text, Instant::now());
        state.record_input(1, b"\x1b[A\r", InputBy::Keys, Instant::now());
        assert_eq!(state.input.submitted.as_deref(), Some("one?"));
    }

    /// Typed beside a question, a wake is refused with it, and only the question
    /// goes on.
    #[test]
    fn a_wake_is_open_until_its_own_turn_is_over() {
        let (wake, one): (&[u8], &[u8]) = (b"wake\r", b"one?\r");
        let mut state = AccountSwitchState::default();
        let began = Instant::now();
        let later = began + std::time::Duration::from_secs(1);
        let tell = |state: &mut AccountSwitchState, bytes: &[u8], by| {
            state.record_input(1, bytes, by, later);
        };
        let over = |state: &mut AccountSwitchState| {
            state.mark_turn_completed(began);
            state.input.wake_is_open
        };
        tell(&mut state, wake, InputBy::Wake);
        assert!(state.input.wake_is_open);
        assert!(!over(&mut state));
        tell(&mut state, one, InputBy::Text);
        tell(&mut state, wake, InputBy::Wake);
        assert_eq!(state.input.submitted.as_deref(), Some("one?"));
        assert!(over(&mut state), "that was the turn of the question");
        assert!(!over(&mut state));
    }

    /// Enter alone submits nothing, so the words before it stay those of gwt.
    #[test]
    fn enter_alone_does_not_make_a_wake_a_question() {
        let mut state = AccountSwitchState::default();
        state.record_input(1, b"wake\r", InputBy::Wake, Instant::now());
        state.record_input(1, b"\r", InputBy::Keys, Instant::now());
        assert!(state.input.by_gwt);
        // And while the wake waits for an account.
        let mut state = limited(None);
        state.record_input(1, b"wake\r", InputBy::Wake, Instant::now());
        state.record_input(1, b"\r", InputBy::Keys, Instant::now());
        state.record_input(1, b"one?\r", InputBy::Text, Instant::now());
        assert_eq!(state.replay.as_deref(), Some("one?"));
    }

    /// A project tells its Project Manager of a change or of due work once.
    #[cfg(unix)]
    #[test]
    fn a_wake_that_made_room_comes_again() {
        use super::super::tests::unbound_fixture;
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let (snapshot, pane) = unbound_fixture(root.path());
        let (mut state, _receiver, _handle) = super::super::owner_fixture(root.path());
        let current = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        state
            .install_pane("pane".into(), 1, pane, current.clone())
            .unwrap();
        let agent = scheduled_agent(&state, root.path(), &snapshot, current);
        state.runtimes.get_mut("pane").unwrap().agent = Some(agent);
        // The wake named planned work, which is told of once for each date.
        let seen = gwt_core::paths::gwt_project_dir_for_repo_path(&state.root)
            .join("project-state/pm-quiet.json");
        std::fs::create_dir_all(seen.parent().unwrap()).unwrap();
        let told = r#"{"snapshot":"a","told":["weekly@1"],"telling":["weekly@1"]}"#;
        std::fs::write(&seen, told).unwrap();
        let mut waits = limited(Some("wake"));
        waits.replay_wakes = true;
        waits.request = limited(None).request;
        state.account_switches.insert("pane".into(), waits);
        // The pane still waits, so what is typed there counts.
        state
            .account_switches
            .get_mut("pane")
            .unwrap()
            .waiting_window = Some(crate::SchedulerWindowObservation {
            monitor_owned: false,
            window_id: "pane".into(),
            issue_number: None,
            status: crate::WindowProcessStatus::Waiting,
            review_dispatch: false,
            hold_reason: None,
            last_output_at: None,
            session_id: None,
            task_agent: None,
        });
        state.remember_account_input("pane", 1, b"one?\r", InputBy::Text, Instant::now());
        assert_eq!(
            state.account_switches["pane"].replay.as_deref(),
            Some("one?")
        );
        let again = || {
            let now = std::fs::read_to_string(&seen).unwrap();
            assert!(!now.contains("weekly@1"), "it is told of again: {now}");
        };
        again();

        // Typed right behind the question, it is refused with it.
        std::fs::write(&seen, told).unwrap();
        state.account_switches.clear();
        let agent = state.runtimes.get_mut("pane").unwrap().agent.as_mut();
        agent.unwrap().snapshot.execution_account = Some(gwt_agent::ExecutionAccount {
            account_id: "one".into(),
            env_key: "CLAUDE_CONFIG_DIR".into(),
            credential_home: None,
            owner_identity: None,
        });
        for (bytes, by) in [(b"one?\r", InputBy::Text), (b"wake\r", InputBy::Wake)] {
            state.remember_account_input("pane", 1, bytes, by, Instant::now());
        }
        let limit = crate::SchedulerFailure::ProviderUsageLimit {
            provider: snapshot.agent_id.command().into(),
            resets_at: None,
            evidence: None,
        };
        assert!(state.request_quota_account_switch("pane", &limit, super::UtcTimestamp::now()));
        again();
    }

    /// The terminal takes both before the refusal of the turn is heard.
    #[test]
    fn a_wake_does_not_take_the_place_of_a_question_whose_turn_is_not_over() {
        let after = |inputs: &[(&[u8], InputBy)]| {
            let mut state = AccountSwitchState::default();
            for (bytes, by) in inputs {
                state.record_input(1, bytes, *by, Instant::now());
            }
            state
        };
        let (question, wake) = (
            (b"a question\r".as_slice(), InputBy::Text),
            (b"wake\r".as_slice(), InputBy::Wake),
        );
        for inputs in [[question, wake], [wake, question]] {
            let mut state = after(&inputs);
            assert_eq!(state.input.submitted.as_deref(), Some("a question"));
            assert!(!state.input.by_gwt);
            // Once it is answered, the next wake counts as before.
            // Two readings of the Windows clock in a row may be the same.
            let answered = Instant::now();
            state.mark_turn_completed(answered);
            state.record_input(
                1,
                wake.0,
                wake.1,
                answered + std::time::Duration::from_secs(1),
            );
            assert_eq!(state.input.submitted.as_deref(), Some("wake"));
        }
        let typed = after(&[(b"by hand\r", InputBy::Keys), wake]);
        assert_eq!(typed.input.submitted.as_deref(), Some("by hand"));
    }

    /// The Project Manager looks around when the person asks. Its turn ends,
    /// and the limit refuses the turn of the question. A tool tells of a prompt
    /// when it is typed, when its turn begins, or not at all.
    #[test]
    fn a_question_typed_in_the_turn_of_a_wake_outlives_that_turn() {
        for told in ["when typed", "when its turn begins", "never"] {
            let mut state = AccountSwitchState::default();
            let tell = |state: &mut AccountSwitchState, text: &[u8], by| {
                state.record_input(1, text, by, Instant::now());
            };
            tell(&mut state, b"wake\r", InputBy::Wake);
            if told != "never" {
                state.prompt_was_heard();
            }
            state.tool_ended();
            tell(&mut state, b"a question\r", InputBy::Text);
            if told == "when typed" {
                state.prompt_was_heard();
            }
            state.mark_turn_completed(Instant::now());
            // A tool that never says when a turn begins is taken as before.
            let waits = (told != "never").then_some("a question");
            assert_eq!(state.input.submitted.as_deref(), waits, "{told}");
            if told == "when its turn begins" {
                state.prompt_was_heard();
            }
            // Its own turn ends it.
            state.mark_turn_completed(Instant::now());
            assert_eq!(state.input.submitted, None, "{told}");
        }
    }

    /// The clock of Windows moves in steps, so two looks right after each other
    /// can see the same time. What comes after this call is later.
    fn the_clock_moves_on() {
        let before = Instant::now();
        while Instant::now() == before {}
    }

    /// They came while gwt typed, and were written once the turn before them had
    /// ended. A limit right after that gives them to the next account.
    #[test]
    fn words_that_waited_for_a_turn_to_end_are_not_of_that_turn() {
        let ended = std::cell::Cell::new(None);
        let (written, at) = super::super::write_words(
            || match ended.get() {
                None => Err(gwt_terminal::pty::INPUT_IS_TAKEN.into()),
                Some(_) => Ok(()),
            },
            || {
                ended.set(Some(Instant::now()));
                the_clock_moves_on();
                false
            },
            || false,
        );
        assert_eq!(written, Ok(()));
        let mut state = AccountSwitchState::default();
        state.mark_turn_completed(ended.get().unwrap());
        state.record_input(1, b"a question\r", InputBy::Text, at);
        assert_eq!(state.input.submitted.as_deref(), Some("a question"));
    }

    /// It was answered in that turn, so it is not asked again.
    #[test]
    fn a_question_read_in_the_turn_of_a_wake_ends_with_that_turn() {
        for heard in [true, false] {
            let mut state = AccountSwitchState::default();
            state.record_input(1, b"wake\r", InputBy::Wake, Instant::now());
            if heard {
                state.prompt_was_heard();
            }
            state.record_input(1, b"a question\r", InputBy::Text, Instant::now());
            state.tool_ended();
            state.mark_turn_completed(Instant::now());
            assert_eq!(state.input.submitted, None, "{heard}");
        }
    }

    #[test]
    fn a_question_that_the_person_cut_off_is_not_asked_again() {
        let mut state = AccountSwitchState::default();
        state.record_input(1, b"a question\r", InputBy::Text, Instant::now());
        state.prompt_was_heard();
        // What waits behind the turn goes on.
        state.record_input(1, b"another\r", InputBy::Text, Instant::now());
        state.forget_what_was_cut_off();
        assert_eq!(state.input.submitted.as_deref(), Some("another"));
        state.forget_what_was_cut_off();
        state.record_input(1, b"wake\r", InputBy::Wake, Instant::now());
        assert_eq!(state.input.submitted.as_deref(), Some("wake"));
    }

    #[test]
    fn only_a_person_at_the_terminal_takes_the_place_of_a_question_that_waits() {
        let after = |replay: &str, bytes: &[u8], by| {
            let mut state = AccountSwitchState {
                replay: Some(replay.into()),
                replay_incarnation: Some(2),
                ..Default::default()
            };
            state.record_input(2, bytes, by, Instant::now());
            state.take_replay(2)
        };
        let question = Some("a question".to_string());
        assert_eq!(after("a question", b"wake\r", InputBy::Wake), question);
        assert_eq!(after("a question", b"another\r", InputBy::Text), question);
        assert_eq!(after("a question", b"x", InputBy::Keys), None);
        assert_eq!(after(super::GO_ON, b"an answer\r", InputBy::Text), None);
    }

    #[test]
    fn account_switch_replay_uses_only_the_new_incarnation_and_never_a_completed_turn() {
        let mut state = AccountSwitchState::default();
        let input_started = Instant::now();
        state.record_input(1, b"finished turn\r", InputBy::Text, input_started);
        assert_eq!(state.input.submitted.as_deref(), Some("finished turn"));
        state.mark_turn_completed(input_started);
        state.record_input(1, b"finished turn\r", InputBy::Text, input_started);
        assert!(state.input.submitted.is_none());

        state.replay = Some("rejected turn".into());
        state.replay_incarnation = Some(2);
        assert_eq!(state.take_replay(1), None);
        assert_eq!(state.take_replay(2).as_deref(), Some("rejected turn"));
        assert_eq!(state.take_replay(2), None);
    }
}
