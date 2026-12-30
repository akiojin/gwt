//! An agent Session's conversation: the words, and between them the work, one
//! folded entry for each run of tool calls (SPEC agent-windows-tabs-split).
//!
//! The words are few and stay in memory. Of a step only its name is kept; what
//! it was given and what came back is read from the tool's record on request.

use std::collections::HashMap;

use gwt_agent::AgentId;
use serde::Serialize;
use serde_json::Value;

use super::{
    same_path, ConversationKey, PmConversationAuthor, PmConversationMessage, PmConversationRole,
};

mod grok;

/// Steps of one entry sent at a time, newest first.
const STEPS_PER_PAGE: usize = 100;
/// A step's text is cut in the middle: how a command began and how it ended
/// are what a person looks for.
const MAX_STEP_TEXT_BYTES: usize = 8 * 1024;
const MAX_TITLE_CHARS: usize = 160;

/// What a run of tool calls between two messages looks like while folded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionWork {
    /// Stays the same while the entry grows.
    pub id: String,
    /// The message the entry stands below. None when the work came first.
    pub after: Option<String>,
    pub steps: usize,
    pub failed: usize,
    /// How many commands ran, and how many files were changed and read. A file
    /// that was opened twice counts once.
    pub commands: usize,
    pub changed_files: usize,
    pub read_files: usize,
    /// Its newest step has no result yet. An ended agent leaves this set, so
    /// read it together with whether the agent is running.
    pub open: bool,
    pub latest: SessionStepName,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionStepName {
    pub kind: SessionStepKind,
    /// The tool's own name for it.
    pub tool: String,
    /// A command, a file, a search. Empty when the tool names nothing.
    pub title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStepKind {
    Shell,
    Read,
    Edit,
    Search,
    Web,
    Agent,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStepState {
    Open,
    Done,
    Failed,
}

/// One unfolded entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionWorkPage {
    pub id: String,
    pub steps: Vec<SessionStep>,
    pub has_older: bool,
}

/// What the agent asks the person with the question tool of its own, until it
/// has the answer. An ended agent leaves it, so read it together with whether
/// the agent is running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionAsking {
    /// The tool call.
    pub id: String,
    /// The message that holds the same words.
    pub message_id: String,
    pub questions: Vec<SessionQuestion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionQuestion {
    pub question: String,
    /// Whether it takes several options.
    pub multiple: bool,
    pub options: Vec<SessionQuestionOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionQuestionOption {
    pub label: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionStep {
    pub id: String,
    #[serde(flatten)]
    pub name: SessionStepName,
    pub state: SessionStepState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub input: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub output: String,
}

/// Where a record stands in the tool's own file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RecordAt {
    pub offset: u64,
    pub len: u64,
}

struct Step {
    id: String,
    name: SessionStepName,
    state: SessionStepState,
    started_at: Option<String>,
    ended_at: Option<String>,
    /// Index of the message it follows.
    after: Option<usize>,
    call: RecordAt,
    result: Option<RecordAt>,
}

#[derive(Default)]
pub(super) struct WorkLog {
    steps: Vec<Step>,
    by_id: HashMap<String, usize>,
    /// The message that the next chunk goes on with, by its index.
    speaking: Option<usize>,
    asking: Option<SessionAsking>,
}

/// What one record adds to a conversation, in the order it says it.
enum Said {
    Message(PmConversationMessage),
    Call {
        id: String,
        name: SessionStepName,
        done: bool,
    },
    Result {
        id: String,
        failed: bool,
    },
    Asking(SessionAsking),
    /// The question with this id has its answer, or was put aside.
    Answered(String),
    /// A piece of a message. One without an id of its own goes on with the
    /// message that the same side is in the middle of.
    Chunk {
        id: Option<String>,
        role: PmConversationRole,
        text: String,
    },
    /// The words before and after this are two messages.
    Pause,
    Step(StepNews),
}

/// What one record of a tool that tells of a step more than once adds to it.
struct StepNews {
    id: String,
    starts: bool,
    kind: Option<SessionStepKind>,
    tool: Option<String>,
    title: Option<String>,
    state: Option<SessionStepState>,
    has_input: bool,
    has_output: bool,
}

impl WorkLog {
    /// Take one record in. Returns the messages it holds.
    pub(super) fn take(
        &mut self,
        value: &Value,
        key: &ConversationKey,
        at: RecordAt,
        identity_seen: &mut bool,
        messages: &mut Vec<PmConversationMessage>,
        message_indices: &mut HashMap<String, usize>,
    ) {
        let said = match key.agent {
            AgentId::ClaudeCode => claude_said(value, key, identity_seen),
            AgentId::GrokBuild => grok::said(value, key, identity_seen),
            _ => codex_said(value, key, at, identity_seen),
        };
        let time = if key.agent == AgentId::GrokBuild {
            grok::time(value)
        } else {
            value["timestamp"].as_str().map(str::to_owned)
        };
        for said in said {
            match said {
                Said::Message(message) => {
                    // The person went on without an answer.
                    if message.role == PmConversationRole::User {
                        self.asking = None;
                    }
                    put_message(message, messages, message_indices);
                }
                Said::Chunk { id, role, text } => {
                    let same = match &id {
                        Some(id) => message_indices.get(id).copied(),
                        None => self.speaking,
                    }
                    .filter(|&index| messages[index].role == role);
                    if let Some(index) = same {
                        let words = &mut messages[index].text;
                        // A person's blocks are texts of their own.
                        if role == PmConversationRole::User && !text.trim().is_empty() {
                            words.push('\n');
                        }
                        words.push_str(&text);
                        self.speaking = same;
                        continue;
                    }
                    let id = id.unwrap_or_else(|| format!("record-{}", at.offset));
                    if let Some(Said::Message(message)) = message(&id, role, text, time.as_deref())
                    {
                        self.speaking = Some(put_message(message, messages, message_indices));
                    }
                }
                Said::Pause => self.speaking = None,
                Said::Asking(asking) => self.asking = Some(asking),
                Said::Answered(id) => {
                    self.asking.take_if(|asking| asking.id == id);
                }
                Said::Step(news) => {
                    self.speaking = None;
                    self.hear(news, at, &time, messages.len().checked_sub(1));
                }
                Said::Call { id, name, done } => {
                    if self.by_id.contains_key(&id) {
                        continue;
                    }
                    self.by_id.insert(id.clone(), self.steps.len());
                    self.steps.push(Step {
                        id,
                        name,
                        state: if done {
                            SessionStepState::Done
                        } else {
                            SessionStepState::Open
                        },
                        started_at: time.clone(),
                        ended_at: time.clone().filter(|_| done),
                        after: messages.len().checked_sub(1),
                        call: at,
                        result: None,
                    });
                }
                Said::Result { id, failed } => {
                    if let Some(step) = self.by_id.get(&id).map(|&index| &mut self.steps[index]) {
                        step.state = if failed {
                            SessionStepState::Failed
                        } else {
                            SessionStepState::Done
                        };
                        step.ended_at = time.clone();
                        step.result = Some(at);
                    }
                }
            }
        }
    }

    fn hear(&mut self, news: StepNews, at: RecordAt, time: &Option<String>, after: Option<usize>) {
        let index = match self.by_id.get(&news.id) {
            Some(&index) => index,
            None if !news.starts => return,
            None => {
                self.by_id.insert(news.id.clone(), self.steps.len());
                self.steps.push(Step {
                    id: news.id,
                    name: SessionStepName {
                        kind: SessionStepKind::Other,
                        tool: String::new(),
                        title: String::new(),
                    },
                    state: SessionStepState::Open,
                    started_at: time.clone(),
                    ended_at: None,
                    after,
                    call: at,
                    result: None,
                });
                self.steps.len() - 1
            }
        };
        let step = &mut self.steps[index];
        if let Some(kind) = news.kind {
            step.name.kind = kind;
        }
        for (name, news) in [
            (&mut step.name.tool, news.tool),
            (&mut step.name.title, news.title),
        ] {
            if let Some(news) = news.filter(|news| !news.is_empty()) {
                *name = news;
            }
        }
        if news.has_input {
            step.call = at;
        }
        if news.has_output {
            step.result = Some(at);
        }
        if let Some(state) = news.state {
            step.state = state;
            step.ended_at = time.clone();
        }
    }

    pub(super) fn asking(&self) -> Option<&SessionAsking> {
        self.asking.as_ref()
    }

    /// The entries below the messages of `ranges`, oldest first.
    pub(super) fn entries(
        &self,
        messages: &[PmConversationMessage],
        ranges: &[std::ops::Range<usize>],
    ) -> Vec<SessionWork> {
        self.steps
            .chunk_by(|one, next| one.after == next.after)
            .filter(|run| match run[0].after {
                Some(after) => ranges.iter().any(|range| range.contains(&after)),
                // Work before the first word belongs to the oldest page.
                None => ranges.iter().any(|range| range.start == 0),
            })
            .map(|run| {
                let newest = &run[run.len() - 1];
                let files = |kind| {
                    run.iter()
                        .filter(|step| step.name.kind == kind)
                        .map(|step| step.name.title.as_str())
                        .collect::<std::collections::HashSet<_>>()
                        .len()
                };
                SessionWork {
                    id: run[0].id.clone(),
                    after: run[0].after.map(|after| messages[after].id.clone()),
                    steps: run.len(),
                    failed: run
                        .iter()
                        .filter(|step| step.state == SessionStepState::Failed)
                        .count(),
                    commands: run
                        .iter()
                        .filter(|step| step.name.kind == SessionStepKind::Shell)
                        .count(),
                    changed_files: files(SessionStepKind::Edit),
                    read_files: files(SessionStepKind::Read),
                    open: newest.state == SessionStepState::Open,
                    latest: newest.name.clone(),
                    started_at: run[0].started_at.clone(),
                    ended_at: newest.ended_at.clone(),
                }
            })
            .collect()
    }

    /// The steps of one entry, with what `read` finds at their records.
    pub(super) fn page(
        &self,
        agent: &AgentId,
        entry: &str,
        before: Option<&str>,
        mut read: impl FnMut(RecordAt) -> Option<Value>,
    ) -> Option<SessionWorkPage> {
        let first = *self.by_id.get(entry)?;
        let after = self.steps[first].after;
        if first > 0 && self.steps[first - 1].after == after {
            return None;
        }
        let run = self.steps[first..]
            .iter()
            .take_while(|step| step.after == after)
            .count();
        let end = before
            .and_then(|id| self.by_id.get(id).copied())
            .map_or(first + run, |index| index.clamp(first, first + run));
        let start = end.saturating_sub(STEPS_PER_PAGE).max(first);
        let steps = self.steps[start..end]
            .iter()
            .map(|step| {
                let call = read(step.call);
                let result = step.result.and_then(&mut read);
                let (input, output) = match agent {
                    AgentId::ClaudeCode => (
                        call.and_then(|record| claude_input(&record, &step.id)),
                        result.and_then(|record| claude_output(&record, &step.id)),
                    ),
                    AgentId::GrokBuild => (
                        call.map(|record| grok::input(&record)),
                        result.map(|record| grok::output(&record)),
                    ),
                    _ => (
                        call.and_then(|record| codex_input(&record["payload"])),
                        result.map(|record| codex_output(&record["payload"]["output"]).0),
                    ),
                };
                SessionStep {
                    id: step.id.clone(),
                    name: step.name.clone(),
                    state: step.state,
                    started_at: step.started_at.clone(),
                    ended_at: step.ended_at.clone(),
                    input: middle_cut(input.unwrap_or_default()),
                    output: middle_cut(output.unwrap_or_default()),
                }
            })
            .collect();
        Some(SessionWorkPage {
            id: entry.to_owned(),
            steps,
            has_older: start > first,
        })
    }
}

/// Add a message, or put the newer form of one in its place.
fn put_message(
    mut message: PmConversationMessage,
    messages: &mut Vec<PmConversationMessage>,
    message_indices: &mut HashMap<String, usize>,
) -> usize {
    // gwt starts an agent with one of its own skills, or with the file that
    // holds a long task. Later ones were asked for by the person.
    if messages.first().is_none_or(|first| first.id == message.id)
        && message.role == PmConversationRole::User
        && ["$gwt-", "/gwt-", crate::launch_runtime::TASK_IN_A_FILE]
            .iter()
            .any(|start| message.text.trim_start().starts_with(start))
    {
        message.author = Some(PmConversationAuthor::Gwt);
    }
    if let Some(&index) = message_indices.get(&message.id) {
        messages[index] = message;
        return index;
    }
    message_indices.insert(message.id.clone(), messages.len());
    messages.push(message);
    messages.len() - 1
}

fn middle_cut(text: String) -> String {
    if text.len() <= MAX_STEP_TEXT_BYTES {
        return text;
    }
    let half = MAX_STEP_TEXT_BYTES / 2;
    let head = (0..=half)
        .rev()
        .find(|&at| text.is_char_boundary(at))
        .unwrap_or(0);
    let tail = (text.len() - half..text.len())
        .find(|&at| text.is_char_boundary(at))
        .unwrap_or(text.len());
    format!(
        "{}\n… {} bytes left out …\n{}",
        &text[..head],
        tail - head,
        &text[tail..]
    )
}

/// The first line that says something, short enough for one row.
fn title_line(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let mut title = line.chars().take(MAX_TITLE_CHARS).collect::<String>();
    if line.chars().nth(MAX_TITLE_CHARS).is_some() {
        title.push('…');
    }
    title
}

/// What a command does, as the agent said it, or else its first line. A call
/// of gwt reads its request from the lines below, so that line names nothing.
pub(super) fn command_title(command: &str, said: Option<&str>) -> String {
    if let Some(said) = said.map(title_line).filter(|said| !said.is_empty()) {
        return said;
    }
    match gwt_request(command) {
        Some(asked) => title_line(&format!("gwt: {asked}")),
        None => title_line(command),
    }
}

/// The operation of `gwtd <<'JSON'`, in words: `issue.view` is "issue view".
/// A command that does more than change its folder first is not only a call.
fn gwt_request(command: &str) -> Option<String> {
    let only_moves = |before: &str| {
        let mut steps = before.rsplit("&&").map(str::trim);
        let last = steps.next().unwrap_or_default();
        !last.contains([';', '|', '\n', ' '])
            && (last.is_empty() || last.ends_with('/') || last.contains('='))
            && steps.all(|step| step.starts_with("cd ") && !step.contains([';', '|', '\n']))
    };
    let request = command.match_indices("gwtd").find_map(|(at, name)| {
        let after = command[at + name.len()..].trim_start_matches(['"', '\'', ' ']);
        (after.starts_with("<<") && only_moves(&command[..at])).then_some(after)
    })?;
    let request = &request[request.find('{')?..];
    let request = serde_json::Deserializer::from_str(request)
        .into_iter::<Value>()
        .next()?
        .ok()?;
    let operation = request["operation"].as_str()?;
    Some(operation.replace(['.', '_'], " "))
}

/// A file as it is called inside the worktree.
fn file_title(path: &str, key: &ConversationKey) -> String {
    let inside = std::path::Path::new(path)
        .strip_prefix(&key.cwd)
        .ok()
        .and_then(|inside| inside.to_str())
        .filter(|inside| !inside.is_empty());
    title_line(inside.unwrap_or(path))
}

fn message(
    id: &str,
    role: PmConversationRole,
    text: String,
    timestamp: Option<&str>,
) -> Option<Said> {
    (!text.trim().is_empty()).then(|| {
        Said::Message(PmConversationMessage {
            id: id.to_owned(),
            role,
            text,
            timestamp: timestamp.map(str::to_owned),
            source_key: None,
            author: None,
        })
    })
}

// --- Claude Code -----------------------------------------------------------

fn claude_said(value: &Value, key: &ConversationKey, identity_seen: &mut bool) -> Vec<Said> {
    // A subagent's own words and steps are one step of this agent.
    if value["sessionId"].as_str() != Some(&key.id) || value["isSidechain"].as_bool() == Some(true)
    {
        return Vec::new();
    }
    let kind = value["type"].as_str();
    // An agent moves about while it works. Its Session is known by the id and
    // by having been in its worktree once.
    if matches!(kind, Some("user" | "assistant"))
        && value["cwd"].as_str().is_some_and(|cwd| {
            let cwd = std::path::Path::new(cwd);
            cwd.starts_with(&key.cwd) || (!*identity_seen && same_path(cwd, &key.cwd))
        })
    {
        *identity_seen = true;
    }
    let time = value["timestamp"].as_str();
    let Some(uuid) = value["uuid"].as_str().filter(|id| !id.is_empty()) else {
        return Vec::new();
    };
    if kind == Some("attachment") {
        let attachment = &value["attachment"];
        // Written while the agent was busy, and taken into that turn.
        if attachment["type"] != "queued_command"
            || attachment["humanTurn"].as_bool() != Some(true)
            || attachment["origin"]["kind"].as_str() != Some("human")
        {
            return Vec::new();
        }
        return attachment["prompt"]
            .as_str()
            .and_then(|text| message(uuid, PmConversationRole::User, text.to_owned(), time))
            .into_iter()
            .collect();
    }
    if !matches!(kind, Some("user" | "assistant")) || value["message"]["role"].as_str() != kind {
        return Vec::new();
    }
    let generated = value["isMeta"].as_bool() == Some(true)
        || value["isCompactSummary"].as_bool() == Some(true)
        || value["promptSource"].as_str() == Some("system")
        || value["origin"]["kind"]
            .as_str()
            .is_some_and(|kind| kind != "human");
    let role = if kind == Some("user") {
        PmConversationRole::User
    } else {
        PmConversationRole::Assistant
    };
    let content = match &value["message"]["content"] {
        Value::String(text) => vec![serde_json::json!({"type": "text", "text": text})],
        Value::Array(blocks) => blocks.clone(),
        _ => return Vec::new(),
    };
    let mut said = Vec::new();
    let mut text = String::new();
    let mut texts = 0;
    let mut say = |text: &mut String, said: &mut Vec<Said>| {
        let words = std::mem::take(text);
        if generated {
            return;
        }
        let words = if role == PmConversationRole::User {
            claude_person_words(&words)
        } else {
            words
        };
        // One record is one message. Only text after a tool call needs an id
        // of its own.
        let id = if texts == 0 {
            uuid.to_owned()
        } else {
            format!("{uuid}:{texts}")
        };
        if let Some(message) = message(&id, role.clone(), words, time) {
            texts += 1;
            said.push(message);
        }
    };
    for block in &content {
        match block["type"].as_str() {
            Some("text") => {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(block["text"].as_str().unwrap_or_default());
            }
            Some("tool_use") => {
                let Some(id) = block["id"].as_str() else {
                    continue;
                };
                // A question and a plan are words, though a tool carries them.
                if let Some(words) = claude_asked(block) {
                    say(&mut text, &mut said);
                    text.push_str(&words);
                    say(&mut text, &mut said);
                    if let Some(Said::Message(message)) = said.last() {
                        let message_id = message.id.clone();
                        said.extend(claude_asking(id, message_id, block).map(Said::Asking));
                    }
                    continue;
                }
                say(&mut text, &mut said);
                said.push(Said::Call {
                    id: id.to_owned(),
                    name: claude_name(block, key),
                    done: false,
                });
            }
            Some("tool_result") => {
                let Some(id) = block["tool_use_id"].as_str() else {
                    continue;
                };
                said.push(Said::Answered(id.to_owned()));
                if let Some(answer) = claude_answered(&value["toolUseResult"]) {
                    text.push_str(&answer);
                    continue;
                }
                said.push(Said::Result {
                    id: id.to_owned(),
                    failed: block["is_error"].as_bool() == Some(true),
                });
            }
            _ => {}
        }
    }
    say(&mut text, &mut said);
    said
}

/// A person's text without what Claude Code put around it.
fn claude_person_words(text: &str) -> String {
    let tag = |name: &str| {
        let start = text.find(&format!("<{name}>"))? + name.len() + 2;
        let end = start + text[start..].find(&format!("</{name}>"))?;
        Some(text[start..end].trim())
    };
    if text.trim_start().starts_with("<local-command-")
        || super::internal_prompt(text)
        || text.trim() == "[Request interrupted by user]"
        || text.trim() == "[Request interrupted by user for tool use]"
    {
        return String::new();
    }
    if let Some(command) = tag("command-name") {
        return match tag("command-args").filter(|args| !args.is_empty()) {
            Some(args) => format!("{command} {args}"),
            None => command.to_owned(),
        };
    }
    let mut words = text.to_owned();
    const OPEN: &str = "<system-reminder>";
    const CLOSE: &str = "</system-reminder>";
    while let Some(start) = words.find(OPEN) {
        let Some(end) = words[start..].find(CLOSE) else {
            break;
        };
        words.replace_range(start..start + end + CLOSE.len(), "");
    }
    words
}

fn claude_asked(block: &Value) -> Option<String> {
    match block["name"].as_str()? {
        "AskUserQuestion" => {
            let questions = block["input"]["questions"].as_array()?;
            let asked = questions
                .iter()
                .filter_map(|question| {
                    let mut words = question["question"].as_str()?.to_owned();
                    for option in question["options"].as_array().into_iter().flatten() {
                        if let Some(label) = option["label"].as_str() {
                            words.push_str("\n- ");
                            words.push_str(label);
                        }
                    }
                    Some(words)
                })
                .collect::<Vec<_>>();
            (!asked.is_empty()).then(|| asked.join("\n\n"))
        }
        "ExitPlanMode" => block["input"]["plan"].as_str().map(str::to_owned),
        _ => None,
    }
}

fn claude_asking(id: &str, message_id: String, block: &Value) -> Option<SessionAsking> {
    let words = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let questions: Vec<_> = block["input"]["questions"]
        .as_array()?
        .iter()
        .map(|question| SessionQuestion {
            question: words(&question["question"]),
            multiple: question["multiSelect"].as_bool() == Some(true),
            options: (question["options"].as_array().into_iter().flatten())
                .map(|option| SessionQuestionOption {
                    label: words(&option["label"]),
                    description: words(&option["description"]),
                })
                .collect(),
        })
        .collect();
    (!questions.is_empty()).then(|| SessionAsking {
        id: id.to_owned(),
        message_id,
        questions,
    })
}

/// The answers in the order of their questions.
fn claude_answered(result: &Value) -> Option<String> {
    let answers = result["answers"].as_object()?;
    Some(
        result["questions"]
            .as_array()?
            .iter()
            .filter_map(|asked| answers.get(asked["question"].as_str()?)?.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

fn claude_name(block: &Value, key: &ConversationKey) -> SessionStepName {
    let tool = block["name"].as_str().unwrap_or_default();
    let input = &block["input"];
    let text = |field: &str| title_line(input[field].as_str().unwrap_or_default());
    let file = |field: &str| file_title(input[field].as_str().unwrap_or_default(), key);
    let (kind, title) = match tool {
        "Bash" | "BashOutput" | "KillShell" | "PowerShell" => (
            SessionStepKind::Shell,
            command_title(
                input["command"].as_str().unwrap_or_default(),
                input["description"].as_str(),
            ),
        ),
        "Read" => (SessionStepKind::Read, file("file_path")),
        "Write" | "Edit" | "MultiEdit" => (SessionStepKind::Edit, file("file_path")),
        "NotebookEdit" => (SessionStepKind::Edit, file("notebook_path")),
        "Grep" | "Glob" => (SessionStepKind::Search, text("pattern")),
        "WebFetch" => (SessionStepKind::Web, text("url")),
        "WebSearch" => (SessionStepKind::Web, text("query")),
        "Task" | "Agent" => (SessionStepKind::Agent, text("description")),
        "Skill" => (SessionStepKind::Other, text("skill")),
        _ => (SessionStepKind::Other, String::new()),
    };
    SessionStepName {
        kind,
        tool: title_line(tool),
        title,
    }
}

fn claude_block<'a>(record: &'a Value, field: &str, id: &str) -> Option<&'a Value> {
    record["message"]["content"]
        .as_array()?
        .iter()
        .find(|block| block[field].as_str() == Some(id))
}

fn claude_input(record: &Value, id: &str) -> Option<String> {
    let input = &claude_block(record, "id", id)?["input"];
    Some(match input["command"].as_str() {
        Some(command) => command.to_owned(),
        None => plain_fields(input),
    })
}

fn claude_output(record: &Value, id: &str) -> Option<String> {
    Some(match &claude_block(record, "tool_use_id", id)?["content"] {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .map(|block| block["text"].as_str().unwrap_or("[Not text]"))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    })
}

/// `name: value` for each field, so that nobody has to read JSON.
fn plain_fields(input: &Value) -> String {
    let Some(fields) = input.as_object() else {
        return input.as_str().map(str::to_owned).unwrap_or_default();
    };
    fields
        .iter()
        .map(|(name, value)| match value {
            Value::String(text) if text.contains('\n') => format!("{name}:\n{text}"),
            Value::String(text) => format!("{name}: {text}"),
            other => format!("{name}: {other}"),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// --- Codex -----------------------------------------------------------------

fn codex_said(
    value: &Value,
    key: &ConversationKey,
    at: RecordAt,
    identity_seen: &mut bool,
) -> Vec<Said> {
    let payload = &value["payload"];
    if value["type"] == "session_meta" {
        // A resumed conversation can carry the head of the one it came from.
        *identity_seen |= payload["id"].as_str() == Some(&key.id)
            && payload["cwd"]
                .as_str()
                .is_some_and(|cwd| same_path(std::path::Path::new(cwd), &key.cwd));
        return Vec::new();
    }
    if value["type"] != "response_item" {
        return Vec::new();
    }
    // Codex does not always write an id. Records are only ever added, so the
    // place of one names it for good.
    let own_id = |field: &str| {
        payload[field]
            .as_str()
            .filter(|id| !id.is_empty())
            .map_or_else(|| format!("record-{}", at.offset), str::to_owned)
    };
    match payload["type"].as_str() {
        Some("message") => codex_message(value, &own_id("id")).into_iter().collect(),
        Some("function_call" | "custom_tool_call" | "local_shell_call") => {
            vec![Said::Call {
                id: own_id("call_id"),
                name: codex_name(payload, key),
                done: false,
            }]
        }
        Some("web_search_call") => vec![Said::Call {
            id: own_id("id"),
            name: codex_name(payload, key),
            done: true,
        }],
        Some("function_call_output" | "custom_tool_call_output") => {
            let Some(id) = payload["call_id"].as_str() else {
                return Vec::new();
            };
            vec![Said::Result {
                id: id.to_owned(),
                failed: codex_output(&payload["output"]).1,
            }]
        }
        _ => Vec::new(),
    }
}

fn codex_message(value: &Value, id: &str) -> Option<Said> {
    let payload = &value["payload"];
    if [value, payload].iter().any(|record| {
        record["origin"]["kind"]
            .as_str()
            .is_some_and(|kind| kind != "human")
    }) {
        return None;
    }
    let (role, block_type) = match payload["role"].as_str()? {
        "user" => (PmConversationRole::User, "input_text"),
        "assistant" => (PmConversationRole::Assistant, "output_text"),
        _ => return None,
    };
    if payload["phase"]
        .as_str()
        .is_some_and(|phase| !matches!(phase, "commentary" | "final" | "final_answer"))
        || payload["channel"]
            .as_str()
            .is_some_and(|channel| !matches!(channel, "commentary" | "final"))
    {
        return None;
    }
    let text = payload["content"]
        .as_array()?
        .iter()
        .filter(|block| block["type"] == block_type)
        .filter_map(|block| block["text"].as_str())
        // Codex sends what it tells the model about the place as a person's.
        .filter(|text| {
            role != PmConversationRole::User
                || (!CODEX_CONTEXT
                    .iter()
                    .any(|start| text.trim_start().starts_with(start))
                    && !super::internal_prompt(text))
        })
        .collect::<Vec<_>>()
        .join("\n");
    message(id, role, text, value["timestamp"].as_str())
}

const CODEX_CONTEXT: [&str; 7] = [
    "<environment_context>",
    "<user_instructions>",
    "# AGENTS.md instructions",
    "<permissions instructions>",
    "<skill>",
    "<turn_aborted>",
    "<hook_prompt ",
];

fn codex_arguments(payload: &Value) -> Value {
    payload["arguments"]
        .as_str()
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or(Value::Null)
}

fn codex_command(payload: &Value) -> Option<String> {
    let arguments = codex_arguments(payload);
    let command = [
        &payload["action"]["command"],
        &arguments["command"],
        &arguments["cmd"],
    ]
    .into_iter()
    .find(|command| !command.is_null())?;
    match command {
        Value::String(command) => Some(command.clone()),
        Value::Array(words) => {
            let words = words.iter().filter_map(Value::as_str).collect::<Vec<_>>();
            // `bash -lc "<what it runs>"`
            Some(match words.as_slice() {
                [_, flag, script] if flag.starts_with('-') && flag.ends_with('c') => {
                    (*script).to_owned()
                }
                words => words.join(" "),
            })
        }
        _ => None,
    }
}

/// The files an `apply_patch` text changes.
fn patched_files(patch: &str, key: &ConversationKey) -> String {
    patch
        .lines()
        .filter_map(|line| {
            ["*** Update File: ", "*** Add File: ", "*** Delete File: "]
                .iter()
                .find_map(|start| line.strip_prefix(start))
        })
        .map(|path| file_title(path.trim(), key))
        .collect::<Vec<_>>()
        .join(", ")
}

fn codex_name(payload: &Value, key: &ConversationKey) -> SessionStepName {
    let tool = match payload["type"].as_str() {
        Some("local_shell_call") => "shell",
        Some("web_search_call") => "web_search",
        _ => payload["name"].as_str().unwrap_or_default(),
    };
    let arguments = codex_arguments(payload);
    let (kind, title) = match tool {
        "shell" | "shell_command" | "exec_command" | "local_shell" => (
            SessionStepKind::Shell,
            command_title(&codex_command(payload).unwrap_or_default(), None),
        ),
        "write_stdin" => (SessionStepKind::Shell, String::new()),
        "apply_patch" => (
            SessionStepKind::Edit,
            title_line(&patched_files(
                payload["input"]
                    .as_str()
                    .or_else(|| arguments["input"].as_str())
                    .unwrap_or_default(),
                key,
            )),
        ),
        "view_image" => (
            SessionStepKind::Read,
            file_title(arguments["path"].as_str().unwrap_or_default(), key),
        ),
        "web_search" => (
            SessionStepKind::Web,
            title_line(payload["action"]["query"].as_str().unwrap_or_default()),
        ),
        "spawn_agent" => (SessionStepKind::Agent, String::new()),
        _ => (SessionStepKind::Other, String::new()),
    };
    SessionStepName {
        kind,
        tool: title_line(tool),
        title,
    }
}

fn codex_input(payload: &Value) -> Option<String> {
    if let Some(command) = codex_command(payload) {
        return Some(command);
    }
    if let Some(input) = payload["input"].as_str() {
        return Some(input.to_owned());
    }
    if let Some(query) = payload["action"]["query"].as_str() {
        return Some(query.to_owned());
    }
    Some(match codex_arguments(payload) {
        Value::Null => payload["arguments"].as_str().unwrap_or_default().to_owned(),
        arguments => plain_fields(&arguments),
    })
}

/// What a call gave back, and whether it says that it failed.
fn codex_output(output: &Value) -> (String, bool) {
    let refused = output["success"].as_bool() == Some(false);
    let text = match output {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .map(|block| block["text"].as_str().unwrap_or("[Not text]"))
            .collect::<Vec<_>>()
            .join("\n"),
        other => other["content"].as_str().unwrap_or_default().to_owned(),
    };
    // An older shell call answers with JSON in a string.
    if let Ok(Value::Object(answer)) = serde_json::from_str::<Value>(&text) {
        if let Some(output) = answer.get("output").and_then(Value::as_str) {
            let code = answer
                .get("metadata")
                .and_then(|metadata| metadata["exit_code"].as_i64());
            return (
                output.to_owned(),
                refused || code.is_some_and(|code| code != 0),
            );
        }
    }
    // Only the lines before the output itself say how the command ended.
    let failed = text
        .lines()
        .take_while(|line| line.trim() != "Output:")
        .take(8)
        .find_map(|line| {
            ["Exit code: ", "Process exited with code "]
                .iter()
                .find_map(|start| line.strip_prefix(start))
        })
        .and_then(|code| code.trim().parse::<i64>().ok())
        .is_some_and(|code| code != 0);
    (text, refused || failed)
}
