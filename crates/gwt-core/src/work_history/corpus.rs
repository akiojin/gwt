//! Every accepted shared event line, stored once and only ever appended.

use std::{
    borrow::Cow,
    collections::{hash_map::DefaultHasher, HashMap},
    fs,
    hash::{Hash, Hasher},
    io::{ErrorKind, Seek, SeekFrom, Write},
    path::PathBuf,
};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::{
    error::{GwtError, Result},
    workspace_projection::{
        decode_workspace_work_event_line, DecodedWorkspaceWorkEvent, WorkEvent,
    },
};

/// Position of an event in the corpus. Stable for the life of the file.
pub type EntryId = u32;

/// What deciding which Works an event concerns needs, without its payload.
pub(super) struct Entry {
    start: usize,
    end: usize,
    /// Name of the shard file the event is written to: the hash of its id.
    shard: [u8; 32],
    pub(super) work: u32,
    /// The trimmed session the event names, interned beside the Works.
    pub(super) session: Option<u32>,
    pub(super) portable: Option<PortableContainer>,
}

/// An event whose container is "the worktree this file was read from".
pub(super) struct PortableContainer {
    pub(super) branch: Option<Box<str>>,
}

#[derive(Default)]
pub(super) struct Names {
    names: Vec<Box<str>>,
    ids: HashMap<Box<str>, u32>,
}

impl Names {
    fn intern(&mut self, name: &str) -> u32 {
        if let Some(id) = self.ids.get(name) {
            return *id;
        }
        let id = self.names.len() as u32;
        self.names.push(name.into());
        self.ids.insert(name.into(), id);
        id
    }

    pub(super) fn get(&self, id: u32) -> &str {
        &self.names[id as usize]
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &str> {
        self.names.iter().map(|name| &**name)
    }
}

#[derive(Deserialize)]
struct EventKey<'a> {
    #[serde(borrow)]
    id: Cow<'a, str>,
    #[serde(borrow)]
    work_item_id: Cow<'a, str>,
    #[serde(borrow, default)]
    agent_session_id: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    execution_container: Option<ContainerKey<'a>>,
}

#[derive(Deserialize)]
struct ContainerKey<'a> {
    #[serde(borrow, default)]
    branch: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    worktree_path: Option<Cow<'a, str>>,
}

pub(super) struct Corpus {
    path: PathBuf,
    text: String,
    /// Bytes of `text` the file already holds.
    persisted: usize,
    /// Digest of the first `digested` bytes of `text`.
    digest: Sha256,
    digested: usize,
    entries: Vec<Entry>,
    pub(super) works: Names,
    pub(super) sessions: Names,
    by_line: Option<HashMap<u64, Vec<EntryId>>>,
    by_shard: Option<HashMap<[u8; 32], Vec<EntryId>>>,
    /// Events that were added under a shard name which another one has.
    pub(super) namesakes: usize,
}

/// Identity of the corpus a ledger was written against.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, Deserialize)]
pub(super) struct CorpusStamp {
    pub(super) bytes: usize,
    pub(super) entries: usize,
    pub(super) sha256: String,
}

impl Corpus {
    pub(super) fn empty(path: PathBuf) -> Self {
        Self {
            path,
            text: String::new(),
            persisted: 0,
            digest: Sha256::new(),
            digested: 0,
            entries: Vec::new(),
            works: Names::default(),
            sessions: Names::default(),
            by_line: None,
            by_shard: None,
            namesakes: 0,
        }
    }

    /// The corpus `stamp` describes. Lines appended after it belong to a pass
    /// that never finished; the next append replaces them.
    pub(super) fn load(path: PathBuf, stamp: &CorpusStamp) -> Option<Self> {
        let mut bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            // Nothing was taken in yet, so nothing was written either.
            Err(error) if error.kind() == ErrorKind::NotFound && stamp.bytes == 0 => Vec::new(),
            Err(_) => return None,
        };
        if bytes.len() < stamp.bytes {
            return None;
        }
        bytes.truncate(stamp.bytes);
        let mut corpus = Self::empty(path);
        corpus.text = String::from_utf8(bytes).ok()?;
        corpus.persisted = corpus.text.len();
        if corpus.sha256() != stamp.sha256 {
            return None;
        }
        let text = std::mem::take(&mut corpus.text);
        let mut start = 0;
        for line in text.split_inclusive('\n') {
            let end = start + line.len() - 1;
            corpus.push_entry(start, end, &text[start..end]).ok()?;
            start = end + 1;
        }
        corpus.text = text;
        (corpus.entries.len() == stamp.entries).then_some(corpus)
    }

    /// Every event line that can still be read from a corpus no ledger
    /// describes. The rest of the file is written again. A corpus that cannot
    /// be read now is an error: it may be the only record of a source that is
    /// gone, and an empty one would replace it.
    pub(super) fn salvage(path: PathBuf) -> Result<Self> {
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error.into()),
        };
        let mut corpus = Self::empty(path);
        for line in bytes.split_inclusive(|byte| *byte == b'\n') {
            let line = line
                .strip_suffix(b"\n")
                .and_then(|line| std::str::from_utf8(line).ok());
            if let Some(line) = line.filter(|line| !line.is_empty()) {
                let _ = corpus.insert(line);
            }
        }
        if corpus.text.as_bytes() == bytes {
            corpus.persisted = corpus.text.len();
        }
        Ok(corpus)
    }

    fn push_entry(&mut self, start: usize, end: usize, line: &str) -> Result<EntryId> {
        let key: EventKey<'_> = serde_json::from_str(line)
            .map_err(|error| GwtError::Other(format!("work history corpus: {error}")))?;
        let work = self.works.intern(&key.work_item_id);
        let session = key
            .agent_session_id
            .as_deref()
            .map(str::trim)
            .filter(|session| !session.is_empty())
            .map(|session| self.sessions.intern(session));
        let portable = key
            .execution_container
            .filter(|container| container.worktree_path.as_deref() == Some("."))
            .map(|container| PortableContainer {
                branch: container.branch.map(|branch| branch.into()),
            });
        if self.entries.len() >= EntryId::MAX as usize {
            return Err(GwtError::Other("work history corpus is full".into()));
        }
        let id = self.entries.len() as EntryId;
        self.entries.push(Entry {
            start,
            end,
            shard: Sha256::digest(key.id.as_bytes()).into(),
            work,
            session,
            portable,
        });
        Ok(id)
    }

    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn entry(&self, id: EntryId) -> &Entry {
        &self.entries[id as usize]
    }

    pub(super) fn entries(&self) -> impl Iterator<Item = (EntryId, &Entry)> {
        self.entries
            .iter()
            .enumerate()
            .map(|(id, entry)| (id as EntryId, entry))
    }

    fn line(&self, id: EntryId) -> &str {
        let entry = self.entry(id);
        &self.text[entry.start..entry.end]
    }

    pub(super) fn event(&self, id: EntryId) -> Result<WorkEvent> {
        match decode_workspace_work_event_line(self.line(id).as_bytes())? {
            DecodedWorkspaceWorkEvent::Known(event) => Ok(*event),
            DecodedWorkspaceWorkEvent::Opaque => Err(GwtError::Other(
                "work history corpus holds an event of an unknown kind".into(),
            )),
        }
    }

    /// Store one event line unless it is already there. `None`: this version
    /// cannot read the line, so it is not part of the history yet.
    pub(super) fn insert(&mut self, line: &str) -> Result<Option<EntryId>> {
        let line = line.trim();
        if self.by_line.is_none() {
            let mut index = HashMap::<u64, Vec<EntryId>>::with_capacity(self.entries.len());
            for id in 0..self.entries.len() as EntryId {
                index.entry(line_hash(self.line(id))).or_default().push(id);
            }
            self.by_line = Some(index);
        }
        let hash = line_hash(line);
        let known = self.by_line.as_ref().and_then(|index| index.get(&hash));
        if let Some(id) = known
            .into_iter()
            .flatten()
            .find(|id| self.line(**id) == line)
        {
            return Ok(Some(*id));
        }
        match decode_workspace_work_event_line(line.as_bytes()) {
            Ok(DecodedWorkspaceWorkEvent::Known(_)) => {}
            Ok(DecodedWorkspaceWorkEvent::Opaque) => return Ok(None),
            Err(error) => {
                tracing::warn!(%error, "work history: skipping an unreadable event");
                return Ok(None);
            }
        }
        self.index_shards();
        let start = self.text.len();
        let id = self.push_entry(start, start + line.len(), line)?;
        self.text.push_str(line);
        self.text.push('\n');
        if let Some(index) = self.by_line.as_mut() {
            index.entry(hash).or_default().push(id);
        }
        if let Some(index) = self.by_shard.as_mut() {
            let shard = self.entries[id as usize].shard;
            let of_this_name = index.entry(shard).or_default();
            self.namesakes += usize::from(!of_this_name.is_empty());
            of_this_name.push(id);
        }
        Ok(Some(id))
    }

    /// The one event a shard file of this name and size can hold. A shard is
    /// immutable and named after its event id, so when a single known event
    /// fits, the file need not be read. Git may have checked it out with a
    /// Windows line end, one byte longer.
    pub(super) fn shard(&mut self, hash: &[u8; 32], file_bytes: u64) -> Option<EntryId> {
        self.index_shards();
        let mut fitting = self.by_shard.as_ref()?.get(hash)?.iter().filter(|id| {
            let line = self.line(**id).len() as u64;
            file_bytes == line + 1 || file_bytes == line + 2
        });
        let only = *fitting.next()?;
        fitting.next().is_none().then_some(only)
    }

    /// The one known event of this shard name.
    pub(super) fn only_shard(&mut self, hash: &[u8; 32]) -> Option<EntryId> {
        self.index_shards();
        match self.by_shard.as_ref()?.get(hash)?.as_slice() {
            [only] => Some(*only),
            _ => None,
        }
    }

    fn index_shards(&mut self) {
        if self.by_shard.is_none() {
            let mut index = HashMap::<[u8; 32], Vec<EntryId>>::with_capacity(self.entries.len());
            for (id, entry) in self.entries() {
                index.entry(entry.shard).or_default().push(id);
            }
            self.by_shard = Some(index);
        }
    }

    /// Make every inserted line durable and describe the result.
    pub(super) fn persist(&mut self) -> Result<CorpusStamp> {
        if self.persisted == 0 && !self.text.is_empty() && self.path.exists() {
            // Another file takes the place of the one these lines were read
            // from only once all of them are in it.
            let whole = self.path.with_extension("jsonl.new");
            let mut file = fs::File::create(&whole)?;
            file.write_all(self.text.as_bytes())?;
            file.sync_all()?;
            drop(file);
            fs::rename(&whole, &self.path)?;
            if let Some(parent) = self.path.parent() {
                super::sync_directory(parent);
            }
            self.persisted = self.text.len();
        }
        if self.persisted < self.text.len() {
            let created = !self.path.exists();
            let mut file = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&self.path)?;
            file.set_len(self.persisted as u64)?;
            file.seek(SeekFrom::Start(self.persisted as u64))?;
            file.write_all(&self.text.as_bytes()[self.persisted..])?;
            file.sync_all()?;
            if created {
                if let Some(parent) = self.path.parent() {
                    super::sync_directory(parent);
                }
            }
            self.persisted = self.text.len();
        }
        Ok(CorpusStamp {
            bytes: self.text.len(),
            entries: self.entries.len(),
            sha256: self.sha256(),
        })
    }

    fn sha256(&mut self) -> String {
        self.digest.update(&self.text.as_bytes()[self.digested..]);
        self.digested = self.text.len();
        format!("{:x}", self.digest.clone().finalize())
    }
}

fn line_hash(line: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    line.hash(&mut hasher);
    hasher.finish()
}
