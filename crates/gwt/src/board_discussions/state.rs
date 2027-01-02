//! What this machine already read from and wrote to one repository's
//! Discussions. Everything here can be rebuilt by reading GitHub again; the
//! posts themselves live in the Board's event log and the outbox.

use std::{
    cell::OnceCell,
    collections::{BTreeMap, HashMap},
    io::Write,
    path::{Path, PathBuf},
};

use gwt_core::timestamp::UtcTimestamp;
use serde::{de::DeserializeOwned, Deserialize, Serialize};

use super::{wire::TopicKey, Failure};

const STATE_FILE: &str = "state.json";
const LEDGER_FILE: &str = "ledger.jsonl";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncState {
    pub visibility: Option<String>,
    /// GitHub's id of the repository.
    pub repository_id: Option<String>,
    /// The repository turned public after posts went to a place that was not.
    /// Only the person's word clears it while the repository stays public.
    pub became_public: bool,
    /// Configured name and resolved id; asked again when the setting changes.
    pub category: Option<(String, String)>,
    /// Past every Discussion that was ever listed, ours or not.
    pub discovery_cursor: Option<String>,
    /// Known topics by Discussion id.
    pub topics: BTreeMap<String, Topic>,
    /// Topic to revisit next regardless of GitHub's activity order.
    pub next_watch: usize,
    pub last_attempt: Option<UtcTimestamp>,
    pub next_attempt: Option<UtcTimestamp>,
    /// Last round that reached GitHub and finished.
    pub last_checked: Option<UtcTimestamp>,
    /// Last round that moved a post either way; decides how often to look.
    pub last_change: Option<UtcTimestamp>,
    pub failure: Option<Failure>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Topic {
    pub key: TopicKey,
    pub number: u64,
    pub url: String,
    /// Activity mark of the last complete read.
    #[serde(default)]
    pub seen: Option<(String, u64)>,
    /// Not completely read yet.
    #[serde(default)]
    pub unread: bool,
    #[serde(default)]
    pub changed_at: Option<UtcTimestamp>,
}

impl SyncState {
    /// Two machines can open a topic for the same Issue at the same moment.
    /// Both stay readable and every machine writes to the older one.
    pub fn topic_for(&self, key: TopicKey) -> Option<(&String, &Topic)> {
        self.topics
            .iter()
            .filter(|(_, topic)| topic.key == key)
            .min_by_key(|(_, topic)| topic.number)
    }
}

/// Read position inside one topic.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TopicPosition {
    pub cursor: Option<String>,
    pub threads: BTreeMap<String, ThreadPosition>,
    /// Where the check of old threads for new replies goes on, when the last
    /// round did not reach the first thread.
    pub older: Option<String>,
    /// Activity mark when that check began. If the topic moved since, the
    /// newest threads have to be checked again.
    pub checking: Option<(String, u64)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ThreadPosition {
    pub cursor: Option<String>,
    pub last_reply: Option<String>,
}

/// Where a post is on GitHub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shared {
    pub entry: String,
    pub topic: String,
    /// Top-level comment of the thread; equals `comment` for its first post.
    pub thread: String,
    pub comment: String,
    /// The GitHub account that wrote it. Absent for posts of this machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

impl Shared {
    pub fn reply_to(&self) -> Option<&str> {
        (self.thread != self.comment).then_some(&self.thread)
    }
}

/// Read on first use: a round in which nothing moved never opens the file.
pub struct Ledger {
    path: PathBuf,
    index: OnceCell<LedgerIndex>,
}

#[derive(Debug, Default)]
struct LedgerIndex {
    by_entry: HashMap<String, Shared>,
    entry_by_comment: HashMap<String, String>,
}

impl Ledger {
    pub fn get(&self, entry_id: &str) -> Option<&Shared> {
        self.index().by_entry.get(entry_id)
    }

    pub fn entry_of(&self, comment_id: &str) -> Option<&str> {
        self.index()
            .entry_by_comment
            .get(comment_id)
            .map(String::as_str)
    }

    /// A torn last line is a post recorded nowhere: it is read or reconciled
    /// again, so it is skipped rather than failing the round.
    fn index(&self) -> &LedgerIndex {
        self.index.get_or_init(|| {
            let mut index = LedgerIndex::default();
            for line in std::fs::read_to_string(&self.path)
                .unwrap_or_default()
                .lines()
            {
                if let Ok(shared) = serde_json::from_str(line) {
                    index.insert(shared);
                }
            }
            index
        })
    }

    /// Append to the file first; the index follows only what was stored.
    pub fn record(&mut self, shared: Vec<Shared>) -> std::io::Result<()> {
        if shared.is_empty() {
            return Ok(());
        }
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Start on a fresh line so a torn one cannot swallow this record.
        let mut lines = b"\n".to_vec();
        for item in &shared {
            serde_json::to_writer(&mut lines, item)?;
            lines.push(b'\n');
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(&lines)?;
        file.sync_data()?;
        self.index();
        let index = self.index.get_mut().expect("the index was just read");
        for item in shared {
            index.insert(item);
        }
        Ok(())
    }
}

impl LedgerIndex {
    fn insert(&mut self, shared: Shared) {
        // Only a local receipt can correct a stale route. The sender and
        // reader both verify that route before recording it. Replay the same
        // correction when rebuilding the index after a restart.
        if let Some(previous) = self.by_entry.get(&shared.entry).filter(|previous| {
            shared.account.is_none()
                && (previous.account.is_some()
                    || previous.topic != shared.topic
                    || previous.reply_to() != shared.reply_to())
        }) {
            self.entry_by_comment.remove(&previous.comment);
            self.by_entry.remove(&shared.entry);
        }
        self.entry_by_comment
            .insert(shared.comment.clone(), shared.entry.clone());
        // Ordinary duplicate arrivals keep their first place.
        self.by_entry.entry(shared.entry.clone()).or_insert(shared);
    }
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn at(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn state(&self) -> SyncState {
        read(&self.dir.join(STATE_FILE)).unwrap_or_default()
    }

    pub fn save_state(&self, state: &SyncState) -> std::io::Result<()> {
        write(&self.dir.join(STATE_FILE), state)
    }

    fn position_path(&self, number: u64) -> PathBuf {
        self.dir.join("topics").join(format!("{number}.json"))
    }

    pub fn position(&self, number: u64) -> TopicPosition {
        read(&self.position_path(number)).unwrap_or_default()
    }

    pub fn save_position(&self, number: u64, position: &TopicPosition) -> std::io::Result<()> {
        write(&self.position_path(number), position)
    }

    pub fn ledger(&self) -> Ledger {
        Ledger {
            path: self.dir.join(LEDGER_FILE),
            index: OnceCell::new(),
        }
    }
}

fn read<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let raw = std::fs::read(path).ok()?;
    serde_json::from_slice(&raw)
        .map_err(|error| tracing::warn!(%error, "Board sync state is unreadable; reading again"))
        .ok()
}

fn write(path: &Path, value: &impl Serialize) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    gwt_github::cache::write_atomic(path, &serde_json::to_vec(value)?)
}
