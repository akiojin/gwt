//! Posts waiting to be confirmed on GitHub: one file per post.
//!
//! A post is filed by whichever process wrote it, while only the one syncing
//! process sends. Separate files keep a slow or failed round from ever
//! blocking a local post (board-remote-discussion-sync FR-003).

use std::{
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
};

use gwt_core::{
    coordination::{BoardDiscussionAct, BoardEntry, BoardEntryKind},
    timestamp::UtcTimestamp,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboxState {
    /// Part of a question that is still open; it stays local until it closes.
    Held,
    Queued,
    /// A send started and its answer was never read. The topic is searched for
    /// the post before it is sent again (FR-012).
    Unconfirmed,
    /// Given up after repeated refusals; needs an explicit retry.
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutboxItem {
    pub entry: BoardEntry,
    pub state: OutboxState,
    /// Question this post belongs to, for the closed-question record (FR-023).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    /// `owner/name` the post was written for. It never goes to another one,
    /// wherever the project's `origin` points later (FR-035).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(default)]
    pub attempts: u32,
    /// Set before a privacy-checked write or on a definite refusal.
    /// Older files have no such flag. An offline failure can
    /// leave zero counted attempts even when the request left this machine.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retry_after_lookup: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl OutboxItem {
    const LEGACY_PENDING: &str = "legacy_delivery_unconfirmed";

    pub fn awaiting_receipt(&self) -> bool {
        self.state == OutboxState::Unconfirmed
            && self.error.as_deref() == Some(Self::LEGACY_PENDING)
    }

    pub fn hold_for_receipt(&mut self) {
        self.error = Some(Self::LEGACY_PENDING.to_string());
    }

    pub fn is_sendable(&self) -> bool {
        matches!(self.state, OutboxState::Queued | OutboxState::Unconfirmed)
    }
}

pub struct Outbox {
    dir: PathBuf,
    repository: Option<String>,
}

impl Outbox {
    pub fn at(dir: PathBuf) -> Self {
        Self {
            dir,
            repository: None,
        }
    }

    /// File and read only what is meant for this repository.
    pub fn bound_for(mut self, repository: String) -> Self {
        self.repository = Some(repository);
        self
    }

    fn item(&self, entry: BoardEntry, state: OutboxState, question: Option<String>) -> OutboxItem {
        OutboxItem {
            entry,
            state,
            question,
            repository: self.repository.clone(),
            attempts: 0,
            retry_after_lookup: false,
            error: None,
        }
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir
            .join(format!("{:x}.json", Sha256::digest(id.as_bytes())))
    }

    /// Posts and the syncing process change states concurrently; the lock is
    /// held for file operations only, never across a network call.
    fn lock(&self) -> std::io::Result<File> {
        std::fs::create_dir_all(&self.dir)?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.dir.join(".lock"))?;
        gwt_core::operation_deadline::lock_exclusive(&file)?;
        Ok(file)
    }

    fn read(&self, id: &str) -> Option<OutboxItem> {
        serde_json::from_slice(&std::fs::read(self.path(id)).ok()?)
            .ok()
            .filter(|item: &OutboxItem| item.repository == self.repository)
    }

    fn write(&self, item: &OutboxItem) -> std::io::Result<()> {
        gwt_github::cache::write_atomic(&self.path(&item.entry.id), &serde_json::to_vec(item)?)
    }

    /// The posts waiting for this repository, oldest first.
    pub fn load(&self) -> Vec<OutboxItem> {
        let mut items = self.load_all();
        items.retain(|item| item.repository == self.repository);
        items
    }

    /// Every waiting post, wherever it is meant to go, oldest first. An
    /// unreadable file is skipped with a warning; it is never deleted.
    pub fn load_all(&self) -> Vec<OutboxItem> {
        let Ok(files) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut items: Vec<OutboxItem> = files
            .flatten()
            .map(|file| file.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .filter_map(|path| {
                let parsed = std::fs::read(&path)
                    .map_err(|error| error.to_string())
                    .and_then(|raw| {
                        serde_json::from_slice(&raw).map_err(|error| error.to_string())
                    });
                match parsed {
                    Ok(item) => Some(item),
                    Err(error) => {
                        tracing::warn!(%error, "unreadable Board outbox item");
                        None
                    }
                }
            })
            .collect();
        items.sort_by(|a, b| {
            (a.entry.created_at, &a.entry.id).cmp(&(b.entry.created_at, &b.entry.id))
        });
        items
    }

    /// Whether the post `id` waits here, wherever it is meant to go.
    pub fn holds(&self, id: &str) -> bool {
        self.path(id).exists()
    }

    /// Whether anything is waiting to be sent, without parsing the items.
    pub fn is_empty(&self) -> bool {
        !std::fs::read_dir(&self.dir).is_ok_and(|files| {
            files
                .flatten()
                .any(|file| file.path().extension().is_some_and(|ext| ext == "json"))
        })
    }

    /// File a post this machine just wrote. Kinds that stay local are dropped
    /// here (FR-001). Returns whether something became ready to send.
    pub fn file_post(&self, entry: &BoardEntry) -> std::io::Result<bool> {
        let mut entry = entry.clone();
        entry.body_html = None;
        if let Some(question) = &entry.person_question {
            // The person it is put to cannot answer a question that waits here
            // for its answer.
            let question = Some(question.question_id.clone());
            let _lock = self.lock()?;
            self.write(&self.item(entry, OutboxState::Queued, question))?;
            return Ok(true);
        }
        let shareable = entry.kind.is_remote_shareable();
        match &entry.discussion {
            Some(BoardDiscussionAct::CloseQuestion { question_id, .. }) => {
                let question_id = question_id.clone();
                let _lock = self.lock()?;
                // A question asked before sharing was on was never filed, so
                // its text stays on this machine even when it closes now.
                let asked = self
                    .read(&question_id)
                    .is_some_and(|item| item.state == OutboxState::Held);
                if !asked && !shareable {
                    return Ok(false);
                }
                for mut item in self.load() {
                    if asked
                        && item.state == OutboxState::Held
                        && item.question.as_deref() == Some(&question_id)
                    {
                        item.state = OutboxState::Queued;
                        self.write(&item)?;
                    }
                }
                self.write(&self.item(entry, OutboxState::Queued, asked.then_some(question_id)))?;
                Ok(true)
            }
            Some(BoardDiscussionAct::AskQuestion) if entry.kind == BoardEntryKind::Question => {
                let _lock = self.lock()?;
                let question = Some(entry.id.clone());
                self.write(&self.item(entry, OutboxState::Held, question))?;
                Ok(false)
            }
            _ if shareable => {
                let _lock = self.lock()?;
                self.write(&self.item(entry, OutboxState::Queued, None))?;
                Ok(true)
            }
            _ => {
                let Some(parent) = entry.parent_id.clone() else {
                    return Ok(false);
                };
                if !self.path(&parent).exists() {
                    return Ok(false);
                }
                let _lock = self.lock()?;
                // An answer to an open question waits with it.
                let question = self
                    .read(&parent)
                    .filter(|item| item.state == OutboxState::Held)
                    .and_then(|item| item.question);
                if question.is_some() {
                    self.write(&self.item(entry, OutboxState::Held, question))?;
                }
                Ok(false)
            }
        }
    }

    /// Record an item's new state, unless it left the outbox meanwhile.
    pub fn update(&self, item: &OutboxItem) -> std::io::Result<()> {
        let _lock = self.lock()?;
        if self.path(&item.entry.id).exists() {
            self.write(item)?;
        }
        Ok(())
    }

    /// The post is confirmed on GitHub.
    pub fn remove(&self, id: &str) -> std::io::Result<()> {
        let _lock = self.lock()?;
        match std::fs::remove_file(self.path(id)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Give refused posts another chance after the user fixed the cause.
    pub fn retry_failed(&self) -> std::io::Result<()> {
        let _lock = self.lock()?;
        for mut item in self.load() {
            if item.state == OutboxState::Failed {
                // A bulk retry is not evidence that an old request failed
                // before delivery. Keep unknown outcomes subject to the
                // legacy signature check, even after another restart.
                item.state = OutboxState::Unconfirmed;
                item.retry_after_lookup |= matches!(
                    item.error.as_deref(),
                    Some("no_permission" | "too_long" | "bad_reference" | "unsafe_writer_stamp")
                );
                item.attempts = 0;
                self.write(&item)?;
            }
        }
        Ok(())
    }
}

pub fn directory(root: &Path) -> PathBuf {
    super::base_dir(root).join("outbox")
}

/// Last instant a post was filed, from the directory alone.
pub fn last_filed(root: &Path) -> Option<UtcTimestamp> {
    std::fs::metadata(directory(root))
        .and_then(|meta| meta.modified())
        .ok()
        .map(UtcTimestamp::from)
}
