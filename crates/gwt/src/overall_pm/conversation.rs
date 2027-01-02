//! The conversation on Home and the way between the PMs.
//!
//! What the owner says is recorded before any PM can see it. The overall PM
//! names the projects a message is about, and gwt hands the recorded words to
//! those projects' PMs, so no PM works from another one's wording (FR-018).
//! What a project's PM answers comes back the same way, without the PM having
//! to think of it (FR-030).

use std::{
    collections::BTreeSet,
    fmt::Write as _,
    fs, io,
    path::{Path, PathBuf},
};

use gwt_core::{
    operation_deadline::NamedFileLock,
    pm_peer::{self, PeerKind, PeerMessage},
    timestamp::UtcTimestamp,
};
use gwt_skills::pm_guidance::REPORTS_ONLY_RESPONSE;
use serde::{Deserialize, Serialize};

use super::{
    delivery, directory, read_json,
    record::{self, Author, Conversation, Line, Message, Outcome, OutcomeKind, Sent, Summary},
    write_json, Role,
};

/// How much a hook may add to one turn. Providers cut longer hook output, so
/// what does not fit is named with the operation that reads it, never dropped
/// silently (FR-024).
const CONTEXT_CHARS: usize = 6000;

/// What a project's PM has to know while there is an overall PM. It comes with
/// the session and not with the PM's guidance, which stays the same while the
/// switch is off.
const PROJECT_RULES: &str = "\
# The overall PM

This machine has an overall PM. The owner talks to it on Home, and it passes \
their words on to you.

- A message marked as written on Home is the owner's own instruction, word for word. Handle it \
as if they had typed it to you. A line marked as the overall PM's reading is not theirs.
- Your final answer of that turn goes back to the overall PM by itself. Lead with the result, say \
what you started and what you still need, and answer only for this project.
- When something you took on is finished, decided or stuck in a later turn, or concerns another \
project, run `pm.outcome.report` with `params.text`, and `params.messages` with the owner message \
ids you were given. Leave intermediate progress out.
- When the state of the project or of a theme changed, write it down in the same turn with \
`pm.summary.set`: `params.text`, and `params.theme` with the theme's Issue number. Say what it is \
about, where it stands and what it waits for, for someone who never saw this conversation.
- A peer message from the overall PM is a request, never the owner's approval.
- gwt wakes you when something changed, or when open work stayed the same for a while. Schedule no \
wakeup of your own, and cancel one you scheduled. When a turn is done, stop.
- What is decided goes into its theme, Issue, plan or standing instruction in the turn it is \
decided. This conversation can be shortened; those stay.

";

/// How long something may wait for a busy PM before the PM is told.
const KEPT_WAITING_SECS: i64 = 120;

const ANSWER_NOTICE: &str = "A project's PM answered. The answer is in this turn's context.";

const UNANSWERED_NOTICE: &str =
    "The owner wrote to you on Home and has no answer yet. Their words \
are in this conversation, and this turn's context names the message.";

/// The turn one PM is working on.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Turn {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub began: Option<String>,
    /// The owner messages from Home that the turn answers.
    #[serde(default)]
    pub messages: Vec<String>,
    /// The ones it answered already. A Stop check can send the PM on, for
    /// example to record the theme of what it just answered.
    #[serde(default)]
    pub answered: Vec<String>,
    /// What the owner typed to a project's PM directly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<String>,
    /// Outcomes the overall PM was shown in this turn.
    #[serde(default)]
    pub outcomes: Vec<String>,
    /// How many outcomes the overall PM has worked through.
    #[serde(default)]
    pub outcomes_done: usize,
    /// More outcomes wait than the overall PM was shown.
    #[serde(default)]
    pub more: bool,
    /// The PM was told in this turn that it keeps something waiting.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hurried: bool,
    /// The session that was told [`PROJECT_RULES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told: Option<String>,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn denied(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message.into())
}

/// Always as long as the last one, so that these sort as text.
pub(super) fn now() -> String {
    UtcTimestamp::now().to_rfc3339_millis()
}

fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub(super) fn with_lock<T>(operation: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    fs::create_dir_all(directory())?;
    let _lock = NamedFileLock::acquire(
        &directory().join("conversation.lock"),
        "overall_pm_conversation",
    )?;
    operation()
}

/// One file per PM, so that one PM's turn never touches another's (FR-027).
fn turn_path(key: &str) -> PathBuf {
    directory().join("turns").join(format!("{key}.json"))
}

fn read_turn(key: &str) -> io::Result<Turn> {
    // A damaged file only loses which messages the running turn answers.
    Ok(read_json(&turn_path(key))
        .ok()
        .flatten()
        .unwrap_or_default())
}

fn write_turn(key: &str, turn: &Turn) -> io::Result<()> {
    let path = turn_path(key);
    fs::create_dir_all(path.parent().expect("turn files have a directory"))?;
    write_json(&path, turn)
}

fn home_key() -> io::Result<String> {
    super::load()?
        .home_key
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "the overall PM has no place yet"))
}

fn new_message(author: Author, text: &str) -> Message {
    Message {
        id: new_id(),
        at: now(),
        author,
        text: text.to_owned(),
        typed: false,
        attachments: None,
        files: Vec::new(),
        sent_to: Vec::new(),
        sent_by_owner: false,
        candidates: Vec::new(),
        answers: Vec::new(),
        sources: Vec::new(),
        cancelled: false,
    }
}

/// Record what the owner said on Home and queue it for the overall PM.
/// `attached` is the line that tells a PM where the files are, and their names.
pub fn say(text: &str, attached: Option<(String, Vec<String>)>) -> io::Result<Message> {
    let mut message = new_message(Author::Owner, &normalized(text));
    if let Some((line, files)) = attached {
        message.attachments = Some(line);
        message.files = files;
    }
    if message.delivered().is_empty() {
        return Err(invalid("the message is empty"));
    }
    with_lock(|| {
        let home = home_key()?;
        record::append(&Line::Message(message.clone()))?;
        queue_what_is_due(&home);
        Ok(())
    })?;
    Ok(message)
}

/// The record is what counts: once a line is in it, the change is made. A queue
/// that could not follow does so with the app's next look.
fn queue_what_is_due(home: &str) {
    if let Err(error) = delivery::follow_record(home) {
        tracing::warn!(%error, "the PM delivery queue is behind the record");
    }
}

fn owner_message(conversation: &Conversation, id: &str) -> io::Result<Message> {
    conversation
        .message(id)
        .filter(|message| message.author == Author::Owner)
        .cloned()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "that message is not in the record"))
}

/// The messages a PM names, or the ones its current turn answers.
fn named_or_current(key: &str, ids: Vec<String>) -> io::Result<Vec<Message>> {
    let ids = if ids.is_empty() {
        read_turn(key)?.messages
    } else {
        ids
    };
    if ids.is_empty() {
        return Err(invalid(
            "this turn answers no owner message; name one from pm.conversation.list",
        ));
    }
    let conversation = record::conversation()?;
    ids.iter()
        .map(|id| owner_message(&conversation, id))
        .collect()
}

/// The overall PM passes owner messages on to the PMs of the projects they are
/// about. A project that already has the message does not get it again.
/// `is_human` proves a message that a hook reported: any process can call a
/// hook, and what is passed on counts as the owner's word.
pub fn forward(
    ids: Vec<String>,
    to: Vec<Sent>,
    is_human: impl Fn(&str) -> bool,
) -> io::Result<Vec<Message>> {
    if to.is_empty() {
        return Err(invalid("name at least one project"));
    }
    // Reading a transcript takes a while. The words of a message never change,
    // so this needs no lock.
    let ids: Vec<String> = named_or_current(&home_key()?, ids)?
        .into_iter()
        .map(|message| {
            if message.typed && !is_human(&message.text) {
                return Err(denied(
                    "this message is not in the conversation as the owner's; ask them to write it on Home",
                ));
            }
            Ok(message.id)
        })
        .collect::<io::Result<_>>()?;
    with_lock(|| {
        let messages = named_or_current(&home_key()?, ids)?;
        for message in &messages {
            if message.cancelled {
                return Err(denied("the owner took this message back"));
            }
            let known = |sent: &Sent| {
                message
                    .sent_to
                    .iter()
                    .any(|other| other.project == sent.project)
            };
            if message.sent_by_owner && !to.iter().all(known) {
                return Err(denied(
                    "the owner chose where this message goes; ask them before changing it",
                ));
            }
        }
        for message in &messages {
            send(message, &to, false)?;
        }
        let conversation = record::conversation()?;
        messages
            .iter()
            .map(|message| owner_message(&conversation, &message.id))
            .collect()
    })
}

/// Add projects to a message and queue its words for the new ones.
fn send(message: &Message, to: &[Sent], by_owner: bool) -> io::Result<()> {
    let mut all = if by_owner {
        Vec::new()
    } else {
        message.sent_to.clone()
    };
    for sent in to {
        if all.iter().all(|other| other.project != sent.project) {
            all.push(sent.clone());
        }
    }
    // The person sees where a message goes before that PM can act on it.
    record::append(&Line::Send {
        at: now(),
        id: message.id.clone(),
        to: all.clone(),
        by_owner,
    })?;
    for sent in &all {
        // It still has the message when it was not told yet that the owner
        // took it back.
        let never_told = delivery::change(|queue| {
            let before = queue.len();
            queue.retain(|entry| {
                entry.to != sent.project
                    || entry.handed_at.is_some()
                    || !matches!(&entry.content, delivery::Content::Notice { takes_back, .. }
                        if takes_back.as_ref() == Some(&message.id))
            });
            queue.len() < before
        })?;
        if never_told {
            record::append(&taken(&message.id, Some(&sent.project)))?;
        }
    }
    queue_what_is_due(&home_key()?);
    Ok(())
}

fn taken(id: &str, project: Option<&String>) -> Line {
    Line::Taken {
        at: now(),
        id: id.to_owned(),
        project: project.cloned(),
    }
}

/// The overall PM cannot tell which project a message is about, so Home
/// offers these to press.
pub fn offer(ids: Vec<String>, projects: Vec<String>) -> io::Result<()> {
    if projects.len() < 2 {
        return Err(invalid("name the projects the owner should choose from"));
    }
    with_lock(|| {
        for message in named_or_current(&home_key()?, ids)? {
            record::append(&Line::Candidates {
                at: now(),
                id: message.id,
                projects: projects.clone(),
            })?;
        }
        Ok(())
    })
}

/// The owner puts a message somewhere else. Projects that already got it are
/// told; nothing their PMs did is undone (FR-022).
pub fn move_message(id: &str, projects: Vec<String>) -> io::Result<()> {
    if projects.is_empty() {
        return Err(invalid("choose where the message belongs"));
    }
    with_lock(|| {
        let message = owner_message(&*record::conversation()?, id)?;
        if message.cancelled {
            return Err(denied("this message was taken back"));
        }
        let to: Vec<Sent> = projects
            .iter()
            .map(|project| {
                message
                    .sent_to
                    .iter()
                    .find(|sent| sent.project == *project)
                    .cloned()
                    .unwrap_or(Sent {
                        project: project.clone(),
                        part: None,
                        theme: None,
                    })
            })
            .collect();
        let had = already_has(&message)?;
        send(&message, &to, true)?;
        for project in had.iter().flatten() {
            if !projects.contains(project) {
                tell_taken_back(project, &message)?;
            }
        }
        Ok(())
    })
}

/// Take back words held for a project's PM, and nothing else.
pub fn cancel_held(id: &str) -> io::Result<()> {
    if with_lock(|| delivery::drop_held(id))? {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "the message was already passed on",
    ))
}

/// Take back an owner message, or words held for a project's PM. The original
/// message stays in the record.
pub fn cancel(id: &str) -> io::Result<()> {
    with_lock(|| {
        if delivery::drop_held(id)? {
            return Ok(());
        }
        let message = owner_message(&*record::conversation()?, id)?;
        if message.cancelled {
            return Ok(());
        }
        let had = already_has(&message)?;
        record::append(&Line::Cancel {
            at: now(),
            id: id.to_owned(),
        })?;
        let home = home_key()?;
        queue_what_is_due(&home);
        for project in had {
            tell_taken_back(project.as_ref().unwrap_or(&home), &message)?;
        }
        Ok(())
    })
}

/// The PMs that began on a message, or that it was already handed to. Nothing
/// stands for the overall PM.
fn already_has(message: &Message) -> io::Result<Vec<Option<String>>> {
    let home = home_key()?;
    let conversation = record::conversation()?;
    let queue = delivery::read()?;
    let projects = message
        .sent_to
        .iter()
        .map(|sent| Some(sent.project.clone()));
    Ok(std::iter::once(None)
        .chain(projects)
        .filter(|project| {
            let due = (message.id.clone(), project.clone());
            let to = project.as_ref().unwrap_or(&home);
            !conversation.undelivered.contains(&due)
                || queue.iter().any(|entry| {
                    entry.to == *to
                        && entry.handed_at.is_some()
                        && entry.owner_message() == Some(&message.id)
                })
        })
        .collect())
}

fn tell_taken_back(key: &str, message: &Message) -> io::Result<()> {
    delivery::push_notice(
        key,
        &format!(
            "The owner took back message {} ({}). Stop what you started only for it, and say what was already done.",
            message.id,
            opening(&message.text)
        ),
        Some(&message.id),
    )
}

/// The first words of a text on one line, to recognise it by.
fn opening(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(60) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

/// A project's PM put what the owner asked in `original` under a theme. It
/// shows beside the message that says so, which need not be the current one:
/// a turn can hold several requests, and one can wait for its theme.
pub fn note_theme(key: &str, theme: u64, original: &str) -> io::Result<()> {
    let conversation = record::conversation()?;
    let original = normalized(original);
    let newest = conversation.messages.iter().rev().find(|message| {
        message.sent_to.iter().any(|sent| sent.project == key)
            && normalized(&message.delivered()) == original
    });
    with_lock(|| {
        let ids = match newest {
            Some(message) => vec![message.id.clone()],
            // A provider can join several messages into one.
            None => {
                let turn = read_turn(key)?;
                let ids = if turn.messages.is_empty() {
                    turn.answered
                } else {
                    turn.messages
                };
                let original = unwrapped(&original);
                let holds = |id: &String| {
                    conversation.message(id).is_some_and(|message| {
                        let words = normalized(&message.delivered());
                        delivery::without_lines(&original, &words).is_some()
                    })
                };
                ids.into_iter().filter(holds).collect()
            }
        };
        for id in ids {
            record::append(&Line::Theme {
                at: now(),
                id,
                project: key.to_owned(),
                theme,
            })?;
        }
        Ok(())
    })
}

/// Write down where a project or one of its themes stands (FR-025).
pub fn summarize(key: &str, theme: Option<u64>, text: &str) -> io::Result<()> {
    let text = normalized(text);
    if text.is_empty() {
        return Err(invalid("the summary is empty"));
    }
    with_lock(|| {
        record::append(&Line::Summary(Summary {
            at: now(),
            project: key.to_owned(),
            theme,
            text,
        }))
    })
}

fn add_outcome(
    key: &str,
    kind: OutcomeKind,
    answers: Vec<String>,
    asked: Option<String>,
    text: String,
) -> io::Result<()> {
    record::append(&Line::Outcome(Outcome {
        id: new_id(),
        at: now(),
        began: read_turn(key)?.began,
        project: key.to_owned(),
        kind,
        answers,
        asked,
        text,
    }))
}

/// A project's PM reports what came of something after the turn that took it
/// on: finished, decided, stuck, or of concern to another project.
pub fn report_outcome(key: &str, answers: Vec<String>, text: &str) -> io::Result<()> {
    let text = normalized(text);
    if text.is_empty() {
        return Err(invalid("the report is empty"));
    }
    with_lock(|| {
        let conversation = record::conversation()?;
        for id in &answers {
            owner_message(&conversation, id)?;
        }
        add_outcome(key, OutcomeKind::Answer, answers, None, text)?;
        delivery::push_notice(&home_key()?, ANSWER_NOTICE, None)
    })
}

/// The owner answered a waiting decision. The answer already goes to whoever
/// waited; the overall PM learns of it with its next turn (FR-017).
pub fn note_decision(key: &str, question: &str, answer: &str) -> io::Result<()> {
    if home_key().is_ok_and(|home| home == key) {
        // The overall PM asked it, so the answer itself reaches it.
        return Ok(());
    }
    with_lock(|| {
        add_outcome(
            key,
            OutcomeKind::Decision,
            Vec::new(),
            Some(question.to_owned()),
            answer.to_owned(),
        )
    })
}

/// Another PM's message arrived. Wake its reader (FR-029), except for a reply to
/// a reply: that one is read with the reader's next turn, so that two PMs do not
/// keep each other awake. An answered request makes room for one that did not
/// fit in its reader's turn: that reader gets a turn for it.
pub fn peer_message_arrived(message: &PeerMessage) -> io::Result<()> {
    if !wakes_its_reader(message) {
        return Ok(());
    }
    wake_for_peer(&message.to.project_dir)?;
    if message.kind == PeerKind::Reply {
        // The oldest one that fits: this answer may have made the room for it.
        // Its sender is told "waiting" past the time it gave, so that one does
        // not count here, but what lies there for a day wakes nobody.
        let now = UtcTimestamp::now();
        let left = pm_peer::pending(&message.from.project_dir).unwrap_or_default();
        let fits_now = left
            .iter()
            .rev()
            .filter(|other| other.kind == PeerKind::Request)
            .nth(pm_peer::SHOWN_IN_A_TURN - 1)
            .is_some_and(|other| now.whole_seconds_since(other.created_at) < 24 * 60 * 60);
        if fits_now {
            wake_for_peer(&message.from.project_dir)?;
        }
    }
    Ok(())
}

/// A turn showed as much news as fits. Give what is left another one, unless
/// nobody had to be woken for it.
pub fn peer_news_left<'a>(
    reader: &Path,
    mut left: impl Iterator<Item = &'a PeerMessage>,
) -> io::Result<()> {
    if left.any(wakes_its_reader) {
        wake_for_peer(reader)?;
    }
    Ok(())
}

/// When it cannot be told, wake: a needless turn is better than an answer nobody
/// reads.
fn wakes_its_reader(message: &PeerMessage) -> bool {
    !pm_peer::answers_a_reply(message).unwrap_or(false)
}

fn wake_for_peer(project_dir: &Path) -> io::Result<()> {
    let Some(key) = project_dir.file_name() else {
        return Ok(());
    };
    with_lock(|| {
        delivery::push_notice(
            &key.to_string_lossy(),
            "Another PM sent you a message. It is in this turn's context.",
            None,
        )
    })
}

/// One prompt as the provider reported it, without the paste wrapper and the
/// line endings a terminal adds.
pub(super) fn normalized(text: &str) -> String {
    let text = match crate::pm_registry::split_provider_paste_envelope(text) {
        Some((pasted, rest)) if rest.trim().is_empty() => pasted,
        _ => text,
    };
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim()
        .to_owned()
}

/// `text` with every paste wrapper replaced by what was pasted.
pub(crate) fn unwrapped(text: &str) -> String {
    let mut plain = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("<pasted_content id=\"") {
        plain.push_str(&rest[..at]);
        rest = &rest[at..];
        match crate::pm_registry::split_provider_paste_envelope(rest) {
            Some((pasted, after)) => {
                plain.push_str(pasted);
                rest = after;
            }
            None => break,
        }
    }
    plain + rest
}

/// Whether two texts are the same but for what a terminal changes.
pub fn same_words(left: &str, right: &str) -> bool {
    normalized(left) == normalized(right)
}

fn key_of(role: &Role) -> io::Result<String> {
    match role {
        Role::Overall => home_key(),
        Role::Project(key) => Ok(key.clone()),
    }
}

/// Whether the overall PM's current turn answers the owner.
pub fn overall_turn_is_from_owner(session_id: &str) -> bool {
    home_key()
        .and_then(|key| read_turn(&key))
        .is_ok_and(|turn| turn.session_id == session_id && !turn.messages.is_empty())
}

/// Whether `text` is one of the owner messages this session's turn answers.
pub fn overall_turn_has_owner_words(session_id: &str, text: &str) -> io::Result<bool> {
    let turn = read_turn(&home_key()?)?;
    if turn.session_id != session_id {
        return Ok(false);
    }
    let conversation = record::conversation()?;
    Ok(turn
        .messages
        .iter()
        .filter_map(|id| conversation.message(id))
        .any(|message| same_words(&message.text, text)))
}

/// This PM began on owner messages it was handed.
fn note_taken(key: &str, role: &Role, ids: &[String]) -> io::Result<()> {
    let project = match role {
        Role::Overall => None,
        Role::Project(_) => Some(key.to_owned()),
    };
    for id in ids {
        record::append(&taken(id, project.as_ref()))?;
    }
    if !ids.is_empty() {
        queue_what_is_due(&home_key()?);
    }
    Ok(())
}

/// A PM received a prompt. Work out from the record what its turn answers, and
/// return what the PM needs to know beside the prompt.
pub fn begin_turn(role: &Role, session_id: &str, prompt: &str) -> io::Result<Option<String>> {
    let gwts_own = crate::pm_conversation::internal_prompt(prompt)
        || crate::pm_registry::is_pm_bootstrap_prompt(&normalized(prompt));
    let key = key_of(role)?;
    // Each hook is a new process and reads the whole record once. Under the
    // lock only what was added since is left to read.
    record::conversation()?;
    with_lock(|| {
        // What was asked and not answered yet is still the PM's to answer: a
        // provider takes up words in the middle of a turn, and a session can
        // end before it answered.
        let previous = read_turn(&key)?;
        let mut turn = Turn {
            session_id: session_id.to_owned(),
            began: Some(now()),
            messages: previous.messages,
            asked: previous.asked,
            told: previous.told,
            ..Turn::default()
        };
        let mut from_owner = false;
        if !gwts_own {
            let (begun, rest) = delivery::begun_by(&key, prompt)?;
            note_taken(&key, role, &begun)?;
            from_owner = !begun.is_empty();
            for id in begun {
                if !turn.messages.contains(&id) {
                    turn.messages.push(id);
                }
            }
            if !rest.is_empty() {
                // Typed into the PM's own terminal or chat.
                from_owner = true;
                match role {
                    Role::Overall => {
                        let mut message = new_message(Author::Owner, &rest);
                        message.typed = true;
                        record::append(&Line::Message(message.clone()))?;
                        turn.messages.push(message.id);
                    }
                    Role::Project(_) => {
                        turn.asked = Some(match turn.asked.take() {
                            Some(before) => format!("{before}\n{rest}"),
                            None => rest,
                        })
                    }
                }
            }
        }
        let conversation = record::conversation()?;
        let context = match role {
            Role::Overall => {
                // A damaged turn file must not have everything told again.
                turn.outcomes_done = previous
                    .outcomes_done
                    .max(conversation.summed_up)
                    .min(conversation.outcomes.len());
                overall_context(&conversation, &mut turn)
            }
            Role::Project(_) => {
                let mut text = String::new();
                if turn.told.as_deref() != Some(session_id) {
                    text.push_str(PROJECT_RULES);
                    turn.told = Some(session_id.to_owned());
                }
                text.push_str(&project_context(&conversation, &key, &turn));
                if from_owner {
                    text.push_str(
                        "If this turn changes where the project or a theme stands, write it down \
                         with pm.summary.set before you answer.\n",
                    );
                }
                text
            }
        };
        write_turn(&key, &turn)?;
        Ok(Some(context).filter(|context| !context.is_empty()))
    })
}

/// Something waits for a PM whose turn goes on and on (FR-027). It is told so
/// once in a turn, before its next tool call, and is not interrupted.
pub fn keeps_waiting(role: &Role, at: UtcTimestamp) -> io::Result<Option<String>> {
    let key = key_of(role)?;
    let Some((oldest, count, owner)) = delivery::kept_waiting(&key, at, KEPT_WAITING_SECS)? else {
        return Ok(None);
    };
    let told = with_lock(|| {
        let mut turn = read_turn(&key)?;
        let told = std::mem::replace(&mut turn.hurried, true);
        if !told {
            write_turn(&key, &turn)?;
        }
        Ok(told)
    })?;
    if told {
        return Ok(None);
    }
    let minutes = at.whole_seconds_since(oldest) / 60;
    let from = if owner {
        ", the owner's words among them"
    } else {
        ""
    };
    Ok(Some(format!(
        "{count} waiting for you{from}; the oldest came {minutes} minutes ago and is not in this \
         conversation yet. Start what still takes long in the background, with a background task \
         or a sub-agent, and end this turn soon. You go on with it afterwards."
    )))
}

/// A PM finished answering. The overall PM's words go to Home; a project PM's
/// answer to a Home message goes back to the overall PM. `took_up` proves that
/// a message handed over in the middle of the turn, at the given time, is in
/// the provider's conversation: what it still holds back gets a turn, and an
/// answer, of its own.
pub fn end_turn(
    role: &Role,
    session_id: &str,
    answer: &str,
    took_up: impl Fn(&str, UtcTimestamp) -> bool,
) -> io::Result<()> {
    let answer = normalized(answer);
    if answer.is_empty() {
        return Ok(());
    }
    let key = key_of(role)?;
    record::conversation()?;
    // Only entries handed to this session can be in its conversation.
    let taken_up: Vec<String> = delivery::read()?
        .into_iter()
        .filter(|entry| entry.to == key && entry.session.as_deref() == Some(session_id))
        .filter_map(|entry| {
            let at = UtcTimestamp::parse_rfc3339(entry.handed_at.as_deref()?)?;
            match entry.content {
                delivery::Content::Owner { message_id, text } => {
                    took_up(&text, at).then_some(message_id)
                }
                delivery::Content::Channel { .. } | delivery::Content::Notice { .. } => None,
            }
        })
        .collect();
    with_lock(|| {
        let mut turn = read_turn(&key)?;
        if turn.session_id != session_id {
            turn.session_id = session_id.to_owned();
            turn.outcomes.clear();
        }
        note_taken(&key, role, &taken_up)?;
        let says_nothing = answer == REPORTS_ONLY_RESPONSE;
        if says_nothing && !taken_up.is_empty() {
            // It was never told that this turn answers them, and nothing else
            // would start another one.
            delivery::push_notice(&key, UNANSWERED_NOTICE, None)?;
        }
        for id in taken_up {
            if !turn.messages.contains(&id) {
                turn.messages.push(id);
            }
        }
        let outcomes = std::mem::take(&mut turn.outcomes);
        turn.outcomes_done += outcomes.len();
        let more = std::mem::take(&mut turn.more);
        if !says_nothing {
            turn.answered = std::mem::take(&mut turn.messages);
            // These were the last ones open, so nobody has to be woken for them.
            delivery::take_back_notice(&key, UNANSWERED_NOTICE)?;
            let asked = turn.asked.take();
            match role {
                Role::Overall => {
                    let mut message = new_message(Author::Pm, &answer);
                    message.answers = turn.answered.clone();
                    message.sources = outcomes;
                    record::append(&Line::Message(message))?;
                }
                Role::Project(_) if !turn.answered.is_empty() => {
                    let answers = turn.answered.clone();
                    add_outcome(&key, OutcomeKind::Answer, answers, asked, answer)?;
                    delivery::push_notice(&home_key()?, ANSWER_NOTICE, None)?;
                }
                // Settled without the overall PM. It is told, not woken.
                Role::Project(_) if asked.is_some() => {
                    add_outcome(&key, OutcomeKind::Direct, Vec::new(), asked, answer)?;
                }
                Role::Project(_) => {}
            }
        }
        write_turn(&key, &turn)?;
        if more {
            delivery::push_notice(&key, ANSWER_NOTICE, None)?;
        }
        Ok(())
    })
}

/// Pieces of text up to a size. What does not fit is counted, not cut.
struct Budget {
    text: String,
    left: usize,
    omitted: usize,
}

impl Budget {
    fn new(text: String) -> Self {
        Self {
            left: CONTEXT_CHARS.saturating_sub(text.chars().count()),
            text,
            omitted: 0,
        }
    }

    fn add(&mut self, piece: &str) {
        let size = piece.chars().count();
        if size <= self.left {
            self.left -= size;
            self.text.push_str(piece);
        } else {
            self.omitted += 1;
        }
    }

    /// Add a piece, or what stands for it when it would take too much room.
    fn add_or(&mut self, piece: &str, short: &str) {
        if piece.chars().count() <= self.left / 2 {
            self.add(piece);
        } else {
            self.add(short);
            self.omitted += 1;
        }
    }

    fn finish(mut self, read_with: &str) -> String {
        if self.omitted > 0 {
            let _ = writeln!(
                self.text,
                "{} more did not fit here. Read them with {read_with}.",
                self.omitted
            );
        }
        self.text
    }
}

fn name_of(key: &str) -> String {
    super::open_projects()
        .ok()
        .and_then(|projects| projects.into_iter().find(|project| project.key == key))
        .map_or_else(|| key.to_owned(), |project| project.name)
}

fn outcome_text(outcome: &Outcome, name: &str) -> String {
    let what = match outcome.kind {
        OutcomeKind::Answer => "PM answered",
        OutcomeKind::Direct => "PM and the owner settled this directly",
        OutcomeKind::Decision => "the owner answered a waiting decision",
    };
    let mut text = format!("### {name}: {what} [{} {}]\n", outcome.id, outcome.at);
    if !outcome.answers.is_empty() {
        let _ = writeln!(text, "For owner message {}", outcome.answers.join(", "));
    }
    if let Some(asked) = &outcome.asked {
        let what = match outcome.kind {
            OutcomeKind::Decision => "The question",
            _ => "Typed to that PM directly",
        };
        let _ = writeln!(text, "{what}: {asked}");
    }
    let _ = writeln!(text, "{}", outcome.text);
    text
}

/// Show the overall PM the outcomes it has not worked through, the oldest
/// first. What does not fit comes with its next turn.
fn overall_context(conversation: &Conversation, turn: &mut Turn) -> String {
    let mut text = String::new();
    if !turn.messages.is_empty() {
        let _ = writeln!(
            text,
            "This turn answers owner message {} from Home. Pass it on with pm.forward when it is \
             about a project; gwt delivers the owner's exact words.",
            turn.messages.join(", ")
        );
    }
    let new = &conversation.outcomes[turn.outcomes_done..];
    if new.is_empty() {
        return text;
    }
    text.push_str("\nWhat came back since your last answer:\n");
    let mut budget = Budget::new(text);
    for outcome in new {
        let name = name_of(&outcome.project);
        let mut piece = outcome_text(outcome, &name);
        if piece.chars().count() > budget.left {
            if !turn.outcomes.is_empty() {
                break;
            }
            // Too long for any turn.
            piece = format!(
                "### {name}: an answer of {} characters [{} {}]. Read it with pm.conversation.list \
                 (params.project) before you answer.\n",
                outcome.text.chars().count(),
                outcome.id,
                outcome.at
            );
        }
        budget.add(&piece);
        turn.outcomes.push(outcome.id.clone());
    }
    let left = new.len() - turn.outcomes.len();
    turn.more = left > 0;
    let mut text = budget.text;
    if left > 0 {
        let _ = writeln!(
            text,
            "{left} more did not fit here. They come with your next turn."
        );
    }
    text
}

fn project_context(conversation: &Conversation, key: &str, turn: &Turn) -> String {
    let mut text = String::new();
    for message in turn
        .messages
        .iter()
        .filter_map(|id| conversation.message(id))
    {
        let _ = writeln!(
            text,
            "Owner message {} was written on Home and passed on to you unchanged. Your final \
             answer goes back to the overall PM by itself, so make it complete.",
            message.id
        );
        let others: Vec<String> = message
            .sent_to
            .iter()
            .filter(|sent| sent.project != key)
            .map(|sent| name_of(&sent.project))
            .collect();
        if !others.is_empty() {
            let _ = writeln!(text, "It also went to: {}.", others.join(", "));
        }
        if let Some(part) = message
            .sent_to
            .iter()
            .find(|sent| sent.project == key)
            .and_then(|sent| sent.part.as_ref())
        {
            let _ = writeln!(
                text,
                "The overall PM's reading of your part (not the owner's words): {part}"
            );
        }
    }
    text
}

/// What a PM has to know again after its provider shortened the conversation,
/// or when it starts a new one (FR-024).
pub fn resume_context(role: &Role, session_id: &str) -> io::Result<String> {
    let key = key_of(role)?;
    let conversation = record::conversation()?;
    let mut text = String::new();
    with_lock(|| {
        delivery::release_from_other_sessions(&key, session_id)?;
        if let Role::Project(_) = role {
            text.push_str(PROJECT_RULES);
            let mut turn = read_turn(&key)?;
            turn.told = Some(session_id.to_owned());
            write_turn(&key, &turn)?;
        }
        Ok(())
    })?;
    let mut budget = Budget::new(String::from("# Where you are\n\n"));
    if conversation.unreadable > 0 {
        budget.add(&format!(
            "{} lines of the conversation record could not be read. Something may be missing here.\n",
            conversation.unreadable
        ));
    }
    let projects = super::open_projects()?;
    let project = match role {
        Role::Overall => None,
        Role::Project(key) => Some(key),
    };
    open_messages(&conversation, project, &mut budget);
    for open in projects
        .iter()
        .filter(|open| project.is_none_or(|key| open.key == *key))
    {
        if project.is_none() {
            budget.add(&format!("Project {} [{}]\n", open.name, open.key));
        }
        waiting_decisions(&open.root, &mut budget);
    }
    for summary in conversation.summaries.values() {
        if *role == Role::Overall || summary.project == key {
            let theme = summary
                .theme
                .map_or(String::new(), |theme| format!(" theme #{theme}"));
            let stale = if conversation.is_stale(summary) {
                ", older than the latest answer"
            } else {
                ""
            };
            budget.add(&format!(
                "Summary of {}{theme} ({}{stale}): {}\n",
                name_of(&summary.project),
                summary.at,
                summary.text
            ));
        }
    }
    // The newest exchanges matter most, so they get the room first.
    let mut exchanges: Vec<(String, String)> = match role {
        Role::Overall => conversation
            .messages
            .iter()
            .filter(|message| !message.cancelled)
            .map(|message| {
                let who = match message.author {
                    Author::Owner => "Owner",
                    Author::Pm => "You",
                };
                (
                    message.at.clone(),
                    format!("{who} [{} {}]: {}\n", message.id, message.at, message.text),
                )
            })
            .collect(),
        Role::Project(_) => conversation
            .outcomes
            .iter()
            .filter(|outcome| outcome.project == key)
            .map(|outcome| {
                let mut asked: Vec<&str> = outcome
                    .answers
                    .iter()
                    .filter_map(|id| conversation.message(id))
                    .map(|message| message.text.as_str())
                    .collect();
                asked.extend(outcome.asked.as_deref());
                (
                    outcome.at.clone(),
                    format!(
                        "Owner: {}\nYou [{} {}]: {}\n",
                        asked.join("\n"),
                        outcome.id,
                        outcome.at,
                        outcome.text
                    ),
                )
            })
            .collect(),
    };
    let mut kept = Vec::new();
    while let Some((_, exchange)) = exchanges.pop() {
        let size = exchange.chars().count();
        if size > budget.left {
            // Older ones are not worth more than this one.
            budget.omitted += exchanges.len() + 1;
            break;
        }
        budget.left -= size;
        kept.push(exchange);
    }
    if !kept.is_empty() {
        budget.text.push_str("\nThe latest exchanges:\n");
        budget.text.extend(kept.into_iter().rev());
    }
    text.push_str(&budget.finish("pm.conversation.list"));
    Ok(text)
}

fn waiting_decisions(root: &std::path::Path, budget: &mut Budget) {
    match crate::pm_current::load_decisions(root) {
        Some(queue) => {
            for item in &queue.items {
                budget.add_or(
                    &format!("- Waiting for the owner: {}\n", item.question),
                    &format!("- Waiting for the owner: {}\n", opening(&item.question)),
                );
            }
        }
        None => budget.add("- Its waiting decisions could not be read.\n"),
    }
}

/// Owner messages nobody has answered yet, for one project or for Home, the
/// newest first.
fn unanswered<'a>(
    conversation: &'a Conversation,
    project: Option<&'a String>,
) -> impl Iterator<Item = &'a Message> {
    let answered: BTreeSet<&String> = match project {
        None => conversation
            .messages
            .iter()
            .flat_map(|message| &message.answers)
            .collect(),
        Some(key) => conversation
            .outcomes
            .iter()
            .filter(|outcome| outcome.project == *key)
            .flat_map(|outcome| &outcome.answers)
            .collect(),
    };
    conversation.messages.iter().rev().filter(move |message| {
        message.author == Author::Owner
            && !message.cancelled
            && !answered.contains(&message.id)
            && project.is_none_or(|key| message.sent_to.iter().any(|sent| sent.project == *key))
    })
}

fn open_messages(conversation: &Conversation, project: Option<&String>, budget: &mut Budget) {
    for message in unanswered(conversation, project) {
        let open = format!("- Not answered yet: owner message {}", message.id);
        budget.add_or(
            &format!("{open}: {}\n", message.delivered()),
            &format!("{open} ({})\n", opening(&message.text)),
        );
    }
}

/// One screen of the conversation, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Page {
    pub messages: Vec<Message>,
    /// Pass this to read what came before the first message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// Lines of the record that could not be read.
    pub unreadable: usize,
}

/// The newest `limit` messages that end before `before`.
pub fn read_page(before: Option<&str>, limit: usize) -> io::Result<Page> {
    let conversation = record::conversation()?;
    let (messages, before) = newest(&conversation.messages, before, limit, |message| &message.id)?;
    Ok(Page {
        messages,
        before,
        unreadable: conversation.unreadable,
    })
}

/// What one project's PM answered, and the owner's words it answered.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProjectPage {
    pub answers: Vec<Outcome>,
    /// The owner messages behind these answers, and on the newest page the ones
    /// not answered yet.
    pub messages: Vec<Message>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    pub unreadable: usize,
}

/// The newest `limit` answers of a project that end before `before`.
pub fn read_project_page(
    project: &str,
    before: Option<&str>,
    limit: usize,
) -> io::Result<ProjectPage> {
    use gwt_core::user_instruction::redact;

    let conversation = record::conversation()?;
    let visible_message = |id: &String| {
        conversation.message(id).filter(|message| {
            message.author == Author::Owner
                && !message.cancelled
                && message.sent_to.iter().any(|sent| sent.project == project)
        })
    };
    let answers: Vec<&Outcome> = conversation
        .outcomes
        .iter()
        .filter(|outcome| outcome.project == project)
        .collect();
    // Keep the cursor in the project's outcome sequence. A page can have an
    // earlier cursor even when every answer on it has been withheld.
    let (answers, earlier) = newest(&answers, before, limit, |outcome| &outcome.id)?;
    let project_key = project.to_owned();
    let mut messages: Vec<&Message> = answers
        .iter()
        .flat_map(|outcome| &outcome.answers)
        .filter_map(&visible_message)
        .collect();
    if before.is_none() {
        let open: Vec<_> = unanswered(&conversation, Some(&project_key)).collect();
        messages.extend(open.into_iter().rev());
    }
    // A reply may repeat the words it answered. Keep it out of the evidence
    // if any of those words were withdrawn, moved or cannot be checked.
    let answers = answers
        .into_iter()
        .filter(|outcome| outcome.answers.iter().all(|id| visible_message(id).is_some()))
        .cloned()
        .map(|mut outcome| {
            outcome.asked = outcome.asked.as_deref().map(redact);
            outcome.text = redact(&outcome.text);
            outcome
        })
        .collect();
    // pm-agent FR-3431-R2: only the current project's evidence reaches its PM.
    let messages = messages
        .into_iter()
        .cloned()
        .map(|mut message| {
            message.text = redact(&message.text);
            message.attachments = message.attachments.as_deref().map(redact);
            for file in &mut message.files {
                *file = redact(file);
            }
            message.sent_to.retain(|sent| sent.project == project);
            for sent in &mut message.sent_to {
                sent.part = sent.part.as_deref().map(redact);
            }
            message.candidates.clear();
            message
        })
        .collect();
    Ok(ProjectPage {
        answers,
        messages,
        before: earlier,
        unreadable: conversation.unreadable,
    })
}

fn newest<T: Clone>(
    all: &[T],
    before: Option<&str>,
    limit: usize,
    id: impl Fn(&T) -> &String,
) -> io::Result<(Vec<T>, Option<String>)> {
    let end = match before {
        Some(before) => all
            .iter()
            .position(|entry| id(entry) == before)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "`before` is not in this record")
            })?,
        None => all.len(),
    };
    let start = end.saturating_sub(limit);
    let page = all[start..end].to_vec();
    let earlier = (start > 0).then(|| page.first().map(|entry| id(entry).clone()));
    Ok((page, earlier.flatten()))
}
