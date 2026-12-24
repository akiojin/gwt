//! `conversation.jsonl`: the append-only record behind the one conversation.
//!
//! Nothing said is ever rewritten. Where a message was passed on, taking it
//! back and what came of it are lines of their own, and a reader folds them
//! into the conversation as it stands now. The file only grows, so a reader
//! that stays up parses only what was added.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Author {
    Owner,
    /// The overall PM.
    Pm,
}

/// A project an owner message was passed on to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sent {
    pub project: String,
    /// What of the message is about this project, when it is about several.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    /// The theme that project's PM put it under.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<u64>,
}

/// One utterance of the conversation on Home.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub at: String,
    pub author: Author,
    pub text: String,
    /// Typed into the overall PM's own terminal, as its prompt hook reported.
    /// Everything else came through Home, which only a person can use.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub typed: bool,
    /// Line that names the attached files. Every PM gets it with the text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<String>,
    /// The names of those files, as the owner knows them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sent_to: Vec<Sent>,
    /// The owner chose where the message went, so the PM cannot change it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sent_by_owner: bool,
    /// The projects it may be about, while the PM cannot tell.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<String>,
    /// The utterances this one answers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<String>,
    /// The project outcomes this one sums up.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancelled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeKind {
    /// What a project's PM answered to a message passed on to it.
    Answer,
    /// What the owner and a project's PM settled without the overall PM.
    Direct,
    /// The owner answered a decision a project was waiting for.
    Decision,
}

/// Something that happened in a project and that the overall PM has to know.
/// Home shows the overall PM's summary, never this.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub id: String,
    pub at: String,
    /// When the PM took up the turn this comes from. A summary written since
    /// then already has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub began: Option<String>,
    pub project: String,
    #[serde(rename = "outcome")]
    pub kind: OutcomeKind,
    /// The owner messages it answers, when they went through Home.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<String>,
    /// What the owner said, when the record does not have it otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<String>,
    pub text: String,
}

/// What a project or one of its themes is about and where it stands, as that
/// project's PM last wrote it down.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub at: String,
    pub project: String,
    /// The Issue number of the theme, or nothing for the project itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<u64>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum Line {
    Message(Message),
    Send {
        at: String,
        id: String,
        to: Vec<Sent>,
        #[serde(default)]
        by_owner: bool,
    },
    Theme {
        at: String,
        id: String,
        project: String,
        theme: u64,
    },
    Candidates {
        at: String,
        id: String,
        projects: Vec<String>,
    },
    Cancel {
        at: String,
        id: String,
    },
    /// The PM began the turn the message started. No project is the overall
    /// PM. Until this line the message still has to reach that PM.
    Taken {
        at: String,
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
    },
    Outcome(Outcome),
    Summary(Summary),
}

/// The conversation with every later line applied.
#[derive(Debug, Clone, Default)]
pub struct Conversation {
    pub messages: Vec<Message>,
    pub outcomes: Vec<Outcome>,
    pub summaries: BTreeMap<(String, Option<u64>), Summary>,
    /// Which owner message still has to reach which PM, the oldest first. No
    /// project is the overall PM. The delivery queue follows this, so a queue
    /// that lost an entry is put right from the record.
    pub(super) undelivered: Vec<(String, Option<String>)>,
    /// How many outcomes the overall PM has summed up on Home.
    pub(super) summed_up: usize,
    /// Summaries that something came after.
    stale: BTreeSet<(String, Option<u64>)>,
    /// Lines that could not be read. The rest is complete.
    pub unreadable: usize,
}

impl Message {
    /// What a PM is given.
    pub fn delivered(&self) -> String {
        match &self.attachments {
            Some(files) if self.text.is_empty() => files.clone(),
            Some(files) => format!("{}\n\n{files}", self.text),
            None => self.text.clone(),
        }
    }
}

impl Conversation {
    pub fn message(&self, id: &str) -> Option<&Message> {
        // What is looked up is nearly always recent.
        self.messages.iter().rev().find(|message| message.id == id)
    }

    pub fn outcome(&self, id: &str) -> Option<&Outcome> {
        self.outcomes.iter().rev().find(|outcome| outcome.id == id)
    }

    /// Whether something was said or done in the project after its summary
    /// was written.
    pub fn is_stale(&self, summary: &Summary) -> bool {
        self.stale
            .contains(&(summary.project.clone(), summary.theme))
    }

    fn with_message(&mut self, id: &str, change: impl FnOnce(&mut Message)) {
        if let Some(message) = self
            .messages
            .iter_mut()
            .rev()
            .find(|message| message.id == id)
        {
            change(message);
        }
    }

    fn apply(&mut self, line: Line) {
        match line {
            Line::Message(message) => {
                if message.author == Author::Owner && !message.typed {
                    self.undelivered.push((message.id.clone(), None));
                }
                if let Some(last) = message.sources.last() {
                    if let Some(index) = self.outcomes.iter().rposition(|one| one.id == *last) {
                        self.summed_up = self.summed_up.max(index + 1);
                    }
                }
                self.messages.push(message);
            }
            Line::Send {
                id, to, by_owner, ..
            } => {
                let had: Vec<String> = self.message(&id).map_or_else(Vec::new, |message| {
                    let had = message.sent_to.iter().map(|sent| sent.project.clone());
                    had.collect()
                });
                self.undelivered.retain(|(message, project)| {
                    *message != id
                        || project
                            .as_ref()
                            .is_none_or(|project| to.iter().any(|sent| sent.project == *project))
                });
                for sent in &to {
                    if !had.contains(&sent.project) {
                        self.undelivered
                            .push((id.clone(), Some(sent.project.clone())));
                    }
                }
                self.with_message(&id, |message| {
                    message.sent_to = to;
                    message.sent_by_owner |= by_owner;
                    message.candidates.clear();
                });
            }
            Line::Theme {
                id, project, theme, ..
            } => self.with_message(&id, |message| {
                for sent in &mut message.sent_to {
                    if sent.project == project {
                        sent.theme = Some(theme);
                    }
                }
            }),
            Line::Candidates { id, projects, .. } => {
                self.with_message(&id, |message| message.candidates = projects)
            }
            Line::Cancel { id, .. } => {
                self.undelivered.retain(|(message, _)| *message != id);
                self.with_message(&id, |message| message.cancelled = true);
            }
            Line::Taken { id, project, .. } => {
                self.undelivered
                    .retain(|(message, to)| *message != id || *to != project);
            }
            Line::Outcome(outcome) => {
                for (key, summary) in &self.summaries {
                    let has_it = outcome
                        .began
                        .as_ref()
                        .is_some_and(|began| summary.at >= *began);
                    if summary.project == outcome.project && !has_it {
                        self.stale.insert(key.clone());
                    }
                }
                self.outcomes.push(outcome);
            }
            Line::Summary(summary) => {
                self.stale.remove(&(summary.project.clone(), summary.theme));
                self.summaries
                    .insert((summary.project.clone(), summary.theme), summary);
            }
        }
    }
}

fn path() -> PathBuf {
    super::directory().join("conversation.jsonl")
}

pub(super) fn append(line: &Line) -> io::Result<()> {
    let path = path();
    let mut options = fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&path)?;
    let mut bytes = Vec::new();
    // An earlier write that stopped halfway must not swallow this one.
    if !ends_with_newline(&path)? {
        bytes.push(b'\n');
    }
    serde_json::to_writer(&mut bytes, line).map_err(io::Error::other)?;
    bytes.push(b'\n');
    file.write_all(&bytes)?;
    file.sync_data()
}

fn ends_with_newline(path: &Path) -> io::Result<bool> {
    let mut file = fs::File::open(path)?;
    if file.seek(SeekFrom::End(0))? == 0 {
        return Ok(true);
    }
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0];
    file.read_exact(&mut last)?;
    Ok(last == *b"\n")
}

struct Folded {
    path: PathBuf,
    /// Bytes already folded, always up to the end of a line.
    offset: u64,
    conversation: Arc<Conversation>,
}

static LAST_READ: Mutex<Option<Folded>> = Mutex::new(None);

/// The conversation as it stands now. Only bytes added since the last call in
/// this process are read.
pub fn conversation() -> io::Result<Arc<Conversation>> {
    let path = path();
    let mut last = LAST_READ.lock().unwrap_or_else(PoisonError::into_inner);
    let mut file = match fs::File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Arc::default()),
        Err(error) => return Err(error),
    };
    let length = file.metadata()?.len();
    let mut read = last
        .take()
        .filter(|read| read.path == path && read.offset <= length)
        .unwrap_or_else(|| Folded {
            path,
            offset: 0,
            conversation: Arc::default(),
        });
    if length > read.offset {
        let mut added = Vec::new();
        file.seek(SeekFrom::Start(read.offset))?;
        file.read_to_end(&mut added)?;
        // A line without its end is still being written.
        let complete = added
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |end| end + 1);
        if complete > 0 {
            let conversation = Arc::make_mut(&mut read.conversation);
            for line in added[..complete].split(|byte| *byte == b'\n') {
                if line.is_empty() {
                    continue;
                }
                match serde_json::from_slice(line) {
                    Ok(line) => conversation.apply(line),
                    Err(_) => conversation.unreadable += 1,
                }
            }
            read.offset += complete as u64;
        }
    }
    let conversation = Arc::clone(&read.conversation);
    *last = Some(read);
    Ok(conversation)
}
