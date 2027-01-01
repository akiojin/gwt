//! What the PMs of one person's computers say to each other
//! (request-task-sharing FR-033 to FR-038).
//!
//! It travels in the same private documents as the requests and the work.
//! Every computer keeps and sends only its own lines, and a thread is read by
//! putting the lines of both together, so a lost or repeated exchange needs no
//! care. Nothing has to be agreed first: both sides are the same person.

use std::path::Path;

use gwt_core::{
    coordination::{QuestionEnding, PERSON_QUESTION_REPLIES},
    sharing::{
        document::{Line, Said},
        git_mailbox, Document, MachineId,
    },
    timestamp::UtcTimestamp,
};

use super::{
    configured_remote, load, lock, older_machines,
    questions::{self, QuestionAction, QuestionView, ReplyView},
    record::{Act, Entry, Role},
    root, save, State,
};

/// How long the lines of a thread that ended still travel.
const KEPT_DAYS: i64 = 14;

/// A question and everything both sides said to it.
struct Thread<'a> {
    asked: &'a Line,
    /// This computer asked.
    mine: bool,
    /// The other computer, as it calls itself.
    other: &'a str,
    /// What came after the question, with whether this computer said it.
    replies: Vec<(&'a Line, bool)>,
    /// The closing of the side that asked.
    closing: Option<&'a Line>,
}

impl Thread<'_> {
    fn waits_for_this_side(&self) -> bool {
        !self.replies.last().map_or(self.mine, |(_, mine)| *mine)
    }

    fn replies_left(&self) -> usize {
        PERSON_QUESTION_REPLIES.saturating_sub(self.replies.len())
    }
}

/// Every thread between this computer and another one, oldest first.
fn threads<'a>(state: &'a State, me: &MachineId) -> Vec<Thread<'a>> {
    let mut threads = Vec::new();
    let asked = |line: &&Line| line.said == Said::Asked;
    for other in &state.others {
        let here = state.lines.iter().filter(|line| line.to == other.machine);
        let there = other.lines.iter().filter(|line| line.to == *me);
        for (question, mine) in here
            .clone()
            .filter(asked)
            .map(|line| (line, true))
            .chain(there.clone().filter(asked).map(|line| (line, false)))
        {
            let mut said: Vec<(&Line, bool)> = here
                .clone()
                .map(|line| (line, true))
                .chain(there.clone().map(|line| (line, false)))
                .filter(|(line, _)| line.question == question.id && line.said != Said::Asked)
                .collect();
            // No clock says who spoke last: each line counts what it answers.
            said.sort_by(|(a, _), (b, _)| (a.turn, a.at, &a.id).cmp(&(b.turn, b.at, &b.id)));
            let closing = said
                .iter()
                .find(|(line, by_me)| *by_me == mine && line.ending().is_some())
                .map(|(line, _)| *line);
            said.retain(|(line, _)| line.ending().is_none());
            threads.push(Thread {
                asked: question,
                mine,
                other: &other.machine_name,
                replies: said,
                closing,
            });
        }
    }
    threads.sort_by(|a, b| (a.asked.at, &a.asked.id).cmp(&(b.asked.at, &b.asked.id)));
    threads
}

fn known(project_root: &Path) -> Result<Option<(State, MachineId)>, String> {
    let Some(remote) = configured_remote() else {
        return Ok(None);
    };
    let state = load(project_root, &remote).map_err(|error| error.to_string())?;
    let me = git_mailbox::machine_id(&root()).map_err(|error| error.to_string())?;
    Ok(Some((state, me)))
}

/// The open questions between this computer and the others, and the computers
/// that can be asked.
pub(super) fn read(project_root: &Path) -> Result<(Vec<QuestionView>, Vec<String>), String> {
    let Some((state, me)) = known(project_root)? else {
        return Ok(Default::default());
    };
    let here = crate::process::current_hostname();
    let questions = threads(&state, &me)
        .iter()
        .filter(|thread| thread.closing.is_none())
        .map(|thread| QuestionView {
            id: thread.asked.id.clone(),
            issue: thread.asked.issue,
            from: (!thread.mine).then(|| thread.other.to_string()),
            to: if thread.mine {
                thread.other.to_string()
            } else {
                here.clone()
            },
            to_this_person: Some(!thread.mine),
            own_computers: true,
            direct: None,
            asked_at: thread.asked.at,
            text: thread.asked.text.clone(),
            replies: thread
                .replies
                .iter()
                .map(|(line, mine)| ReplyView {
                    id: line.id.clone(),
                    from: (!mine).then(|| thread.other.to_string()),
                    by_person: false,
                    at: line.at,
                    text: line.text.clone(),
                    direct: None,
                    held: false,
                })
                .collect(),
            agent_replies_left: thread.replies_left(),
            waits_for_this_side: thread.waits_for_this_side(),
            held: None,
            spent: None,
        })
        .collect();
    let computers = state
        .others
        .into_iter()
        .map(|other| other.machine_name)
        .collect();
    Ok((questions, computers))
}

/// What was said, for the record of both sides.
pub(super) fn record(project_root: &Path) -> Result<Vec<Entry>, String> {
    let Some((state, me)) = known(project_root)? else {
        return Ok(Vec::new());
    };
    let mut entries = Vec::new();
    for thread in threads(&state, &me) {
        let mut add = |line: &Line, mine: bool, act| {
            entries.push(Entry {
                at: line.at,
                by: (!mine).then(|| thread.other.to_string()),
                with: mine.then(|| thread.other.to_string()),
                machine: None,
                own_computers: true,
                issue: thread.asked.issue,
                question: Some(thread.asked.id.clone()),
                ending: line.ending(),
                ..Entry::here(act, Role::Pm)
            });
        };
        add(thread.asked, thread.mine, Act::Asked);
        for (line, mine) in &thread.replies {
            add(line, *mine, Act::Answered);
        }
        if let Some(closing) = thread.closing {
            add(closing, thread.mine, Act::Closed);
        }
    }
    Ok(entries)
}

/// Say `action` to another computer of this person. `None` when it is about a
/// question between people.
pub(super) fn act(project_root: &Path, action: &QuestionAction) -> Option<Result<String, String>> {
    let is_own = match action {
        QuestionAction::AskComputer { .. } => true,
        QuestionAction::Ask { .. } => false,
        QuestionAction::Answer { question, .. } | QuestionAction::Close { question, .. } => {
            match known(project_root) {
                Ok(Some((state, me))) => threads(&state, &me)
                    .iter()
                    .any(|thread| thread.asked.id == *question),
                Ok(None) => false,
                Err(error) => return Some(Err(error)),
            }
        }
    };
    is_own.then(|| say(project_root, action))
}

fn say(project_root: &Path, action: &QuestionAction) -> Result<String, String> {
    let remote = configured_remote().ok_or(
        "the person's computers are not connected; only the person connects them, in Settings > System under My computers",
    )?;
    let text = questions::text_of(action)?;
    let _lock = lock(project_root).map_err(|error| error.to_string())?;
    let mut state = load(project_root, &remote).map_err(|error| error.to_string())?;
    let me = git_mailbox::machine_id(&root()).map_err(|error| error.to_string())?;
    let now = UtcTimestamp::now();
    let threads = threads(&state, &me);
    let find = |id: &str| {
        let thread = threads
            .iter()
            .find(|thread| thread.asked.id == *id)
            .ok_or_else(|| format!("no question {id}; read pm.team_question"))?;
        if thread.closing.is_some() {
            return Err(format!("question {id} is closed"));
        }
        Ok(thread)
    };
    let id = uuid::Uuid::new_v4().to_string();
    let line = |question: &str, thread: Option<&Thread<'_>>, to: MachineId, said| Line {
        id: id.clone(),
        question: question.into(),
        to,
        // One more than anything this computer has heard in the thread.
        turn: thread.map_or(0, |thread| {
            let last = thread.replies.iter().map(|(line, _)| line.turn).max();
            last.unwrap_or(0) + 1
        }),
        issue: None,
        said,
        text: gwt_core::feedback::mask_shared_text(text, project_root),
        at: now,
    };
    let partner = |thread: &Thread<'_>| {
        if thread.mine {
            Ok(thread.asked.to.clone())
        } else {
            let holds = |other: &&Document| other.lines.contains(thread.asked);
            let asker = state.others.iter().find(holds);
            asker
                .map(|other| other.machine.clone())
                .ok_or("the other computer cannot be read")
        }
    };
    let line = match action {
        QuestionAction::AskComputer {
            computer, issue, ..
        } => {
            let named: Vec<&Document> = state
                .others
                .iter()
                .filter(|other| other.machine_name.eq_ignore_ascii_case(computer.trim()))
                .collect();
            let [other] = named.as_slice() else {
                let names: Vec<&str> = state
                    .others
                    .iter()
                    .map(|other| other.machine_name.as_str())
                    .collect();
                return Err(format!(
                    "{} of the person's other computers are named {computer:?}; known here: {}",
                    named.len(),
                    if names.is_empty() {
                        "none yet".into()
                    } else {
                        names.join(", ")
                    }
                ));
            };
            // The first line to anybody makes this computer unreadable for
            // each of them. One that said nothing for long may be gone.
            let lately = now - time::Duration::days(KEPT_DAYS);
            let older = older_machines(&remote).map_err(|error| error.to_string())?;
            let behind: Vec<&str> = state
                .others
                .iter()
                .filter(|known| known.machine == other.machine || known.at > lately)
                .filter(|known| older.contains(&known.machine))
                .map(|known| known.machine_name.as_str())
                .collect();
            if !behind.is_empty() {
                return Err(format!(
                    "gwt on {} is older and cannot read this; ask the person to update gwt there, then ask again",
                    behind.join(", ")
                ));
            }
            let own = threads.iter().filter(|thread| thread.mine);
            let open = own
                .clone()
                .filter(|thread| thread.closing.is_none() && thread.asked.to == other.machine)
                .count();
            let day_ago = now - time::Duration::days(1);
            let today = own.filter(|thread| thread.asked.at > day_ago).count();
            questions::within_limits(open, today, &other.machine_name)?;
            Line {
                issue: *issue,
                ..line(&id, None, other.machine.clone(), Said::Asked)
            }
        }
        QuestionAction::Answer { question, .. } => {
            let thread = find(question)?;
            if thread.replies_left() == 0 {
                return Err(format!(
                    "the agents wrote {PERSON_QUESTION_REPLIES} posts; tell the person where it stands, close it, and ask anew if they want it to go on"
                ));
            }
            line(question, Some(thread), partner(thread)?, Said::Answered)
        }
        QuestionAction::Close {
            question, ending, ..
        } => {
            let thread = find(question)?;
            if !thread.mine {
                return Err("only the side that asked closes a question; answer it instead".into());
            }
            if *ending == QuestionEnding::Resolved && thread.replies.is_empty() {
                return Err("nobody answered yet; withdraw it or wait".into());
            }
            let said = Said::Closed { ending: *ending };
            line(question, Some(thread), partner(thread)?, said)
        }
        QuestionAction::Ask { .. } => return Err("name the computer with ask_computer".into()),
    };
    let question = line.question.clone();
    drop(threads);
    state.lines.push(line);
    save(project_root, &state).map_err(|error| error.to_string())?;
    Ok(question)
}

/// Put this computer's lines into what it says. While the person stopped the
/// questions, nothing new leaves, and what was said already stays readable.
pub(super) fn tell(state: &mut State, me: &MachineId, stopped: bool, document: &mut Document) {
    let long_ago = document.at - time::Duration::days(KEPT_DAYS);
    let over: Vec<String> = {
        let threads = threads(state, me);
        state
            .lines
            .iter()
            .filter(|line| line.at < long_ago)
            .filter(|line| {
                let thread = threads
                    .iter()
                    .find(|thread| thread.asked.id == line.question);
                match thread {
                    Some(thread) => thread.closing.is_some_and(|closing| closing.at < long_ago),
                    // The side that asked let it go, or cannot be read now.
                    None => state.others.iter().any(|other| other.machine == line.to),
                }
            })
            .map(|line| line.id.clone())
            .collect()
    };
    state.lines.retain(|line| !over.contains(&line.id));
    let sent = state.published.as_ref().map(|before| &before.lines);
    // Nobody answered, so nothing has to be told of it any more.
    let taken_back: Vec<&str> = threads(state, me)
        .iter()
        .filter(|thread| thread.mine && thread.replies.is_empty() && thread.closing.is_some())
        .map(|thread| thread.asked.id.as_str())
        .collect();
    document.lines = state
        .lines
        .iter()
        .filter(|line| !taken_back.contains(&line.question.as_str()))
        .filter(|line| !stopped || sent.is_some_and(|sent| sent.contains(line)))
        .cloned()
        .collect();
    document.set_version();
}

#[cfg(test)]
#[path = "own_questions_tests.rs"]
mod tests;
