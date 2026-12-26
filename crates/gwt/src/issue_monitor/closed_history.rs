//! The history of closed Issues, stored outside the preferences record
//! (Issue #7575).
//!
//! Every launch, settlement and settings change reads and writes the whole
//! record. These four collections grow with every Issue a project ever closed
//! and cannot be pruned: dropping one changes what a later reopen does. The
//! record therefore names them by content instead of holding them. An
//! unchanged history costs a save nothing, and a load shares what it already
//! read.
//!
//! The record says so with schema version 3. A gwt older than this refuses
//! that version instead of reading an empty history, because an empty history
//! would close reopened Issues a second time.

use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, OnceLock};

use super::*;

/// The stored schema of a record whose closed history lives beside it. It is
/// read back as schema 2, which is what every other rule about it is.
pub(crate) const SPLIT_HISTORY_SCHEMA_VERSION: u32 = 3;
pub(crate) const HISTORY_FIELD: &str = "closed_issue_history";
/// The record's own names for the four collections.
pub(crate) const FIELDS: [&str; 4] = [
    "closure_records",
    "completion_records",
    "merged_issues",
    "merged_issue_settlements",
];
const DIRECTORY: &str = "closed-issue-history";
const BEFORE_SPLIT: &str = "before-split.json";
/// How long a superseded history stays for a reader that opened the record
/// just before it was replaced.
const SUPERSEDED_FOR: std::time::Duration = std::time::Duration::from_secs(3600);
/// Histories this process has read or written: the projects open at once, and
/// the previous generation of each.
const REMEMBERED: usize = 32;

/// An entry of the closed history, and how a project's state looks it up.
pub trait HistoryEntry: Clone {
    type Index: Clone + Default;

    fn index(entries: &[Self]) -> Self::Index;
    fn entries(index: &Self::Index) -> Vec<Self>;
    fn count(index: &Self::Index) -> usize;
}

fn index_by_issue<T: Clone>(
    entries: &[T],
    issue_number: impl Fn(&T) -> u64,
    settle: impl Fn(&T, &T) -> T,
) -> BTreeMap<u64, T> {
    let mut index = BTreeMap::new();
    for entry in entries {
        let settled = index
            .get(&issue_number(entry))
            .map_or_else(|| entry.clone(), |current| settle(current, entry));
        index.insert(issue_number(entry), settled);
    }
    index
}

/// The numbers in `history` that `known` lacks. Both are in ascending order, so
/// one pass over each finds them: a lookup for every closed Issue is most of
/// what a save would spend on a long history.
pub(super) fn absent_from<'a>(
    history: impl Iterator<Item = u64>,
    known: impl Iterator<Item = &'a u64>,
) -> Vec<u64> {
    let mut known = known.copied().peekable();
    history
        .filter(|number| {
            while known.next_if(|known| known < number).is_some() {}
            known.peek() != Some(number)
        })
        .collect()
}

impl HistoryEntry for IssueClosureRecord {
    type Index = BTreeMap<u64, Self>;

    fn index(entries: &[Self]) -> Self::Index {
        index_by_issue(
            entries,
            |record| record.issue_number,
            IssueMonitorState::merge_closure_pair,
        )
    }

    fn entries(index: &Self::Index) -> Vec<Self> {
        index.values().cloned().collect()
    }

    fn count(index: &Self::Index) -> usize {
        index.len()
    }
}

impl HistoryEntry for IssueCompletionRecord {
    type Index = BTreeMap<u64, Self>;

    fn index(entries: &[Self]) -> Self::Index {
        index_by_issue(
            entries,
            |record| record.issue_number,
            |current, incoming| {
                if incoming.supersedes(current) {
                    incoming.clone()
                } else {
                    current.clone()
                }
            },
        )
    }

    fn entries(index: &Self::Index) -> Vec<Self> {
        index.values().cloned().collect()
    }

    fn count(index: &Self::Index) -> usize {
        index.len()
    }
}

impl HistoryEntry for MergedIssueSettlement {
    type Index = BTreeMap<u64, Self>;

    fn index(entries: &[Self]) -> Self::Index {
        index_by_issue(
            entries,
            |settlement| settlement.issue_number,
            |_, incoming| incoming.clone(),
        )
    }

    fn entries(index: &Self::Index) -> Vec<Self> {
        index.values().cloned().collect()
    }

    fn count(index: &Self::Index) -> usize {
        index.len()
    }
}

impl HistoryEntry for u64 {
    type Index = BTreeSet<u64>;

    fn index(entries: &[Self]) -> Self::Index {
        entries.iter().copied().collect()
    }

    fn entries(index: &Self::Index) -> Vec<Self> {
        index.iter().copied().collect()
    }

    fn count(index: &Self::Index) -> usize {
        index.len()
    }
}

#[derive(Debug)]
struct Entries<T: HistoryEntry> {
    entries: Vec<T>,
    index: OnceLock<Arc<T::Index>>,
}

impl<T: HistoryEntry> Clone for Entries<T> {
    fn clone(&self) -> Self {
        self.entries.clone().into()
    }
}

impl<T: HistoryEntry> From<Vec<T>> for Entries<T> {
    fn from(entries: Vec<T>) -> Self {
        Self {
            entries,
            index: OnceLock::new(),
        }
    }
}

/// A list that its copies share until one of them changes it, together with
/// the lookup made from it.
pub struct SharedHistory<T: HistoryEntry>(Arc<Entries<T>>);

impl<T: HistoryEntry> SharedHistory<T> {
    pub fn is_empty(&self) -> bool {
        self.0.entries.is_empty()
    }

    fn is_same_as(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub(super) fn index(&self) -> Arc<T::Index> {
        Arc::clone(
            self.0
                .index
                .get_or_init(|| Arc::new(T::index(&self.0.entries))),
        )
    }
}

impl<T: HistoryEntry + std::fmt::Debug> std::fmt::Debug for SharedHistory<T> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.entries.fmt(formatter)
    }
}

impl<T: HistoryEntry> Clone for SharedHistory<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T: HistoryEntry> Default for SharedHistory<T> {
    fn default() -> Self {
        Vec::new().into()
    }
}

impl<T: HistoryEntry + PartialEq> PartialEq for SharedHistory<T> {
    fn eq(&self, other: &Self) -> bool {
        self.is_same_as(other) || self.0.entries == other.0.entries
    }
}

impl<T: HistoryEntry + Eq> Eq for SharedHistory<T> {}

impl<T: HistoryEntry> Deref for SharedHistory<T> {
    type Target = Vec<T>;

    fn deref(&self) -> &Vec<T> {
        &self.0.entries
    }
}

impl<T: HistoryEntry> DerefMut for SharedHistory<T> {
    fn deref_mut(&mut self) -> &mut Vec<T> {
        let own = Arc::make_mut(&mut self.0);
        own.index = OnceLock::new();
        &mut own.entries
    }
}

impl<T: HistoryEntry> From<Vec<T>> for SharedHistory<T> {
    fn from(entries: Vec<T>) -> Self {
        Self(Arc::new(entries.into()))
    }
}

impl<T: HistoryEntry> FromIterator<T> for SharedHistory<T> {
    fn from_iter<I: IntoIterator<Item = T>>(entries: I) -> Self {
        entries.into_iter().collect::<Vec<_>>().into()
    }
}

impl<T: HistoryEntry + PartialEq> PartialEq<Vec<T>> for SharedHistory<T> {
    fn eq(&self, other: &Vec<T>) -> bool {
        self.0.entries == *other
    }
}

impl<T: HistoryEntry + PartialEq, const N: usize> PartialEq<[T; N]> for SharedHistory<T> {
    fn eq(&self, other: &[T; N]) -> bool {
        self.0.entries.as_slice() == other.as_slice()
    }
}

impl<'a, T: HistoryEntry> IntoIterator for &'a SharedHistory<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.entries.iter()
    }
}

impl<T: HistoryEntry> IntoIterator for SharedHistory<T> {
    type Item = T;
    type IntoIter = std::vec::IntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        Arc::unwrap_or_clone(self.0).entries.into_iter()
    }
}

impl<T: HistoryEntry + Serialize> Serialize for SharedHistory<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.entries.serialize(serializer)
    }
}

impl<'de, T: HistoryEntry + Deserialize<'de>> Deserialize<'de> for SharedHistory<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::deserialize(deserializer).map(Self::from)
    }
}

/// The lookup a project's state works on. While it stays as it was read, it
/// is stored again as the very list it came from.
pub(crate) struct HistoryIndex<T: HistoryEntry> {
    index: Arc<T::Index>,
    stored: OnceLock<SharedHistory<T>>,
}

impl<T: HistoryEntry> HistoryIndex<T> {
    pub(super) fn stored(&self) -> SharedHistory<T> {
        self.stored
            .get_or_init(|| {
                // It carries the lookup it was made from, so that reading it
                // back is seen to change nothing.
                SharedHistory(Arc::new(Entries {
                    entries: T::entries(&self.index),
                    index: OnceLock::from(Arc::clone(&self.index)),
                }))
            })
            .clone()
    }

    pub(super) fn is(&self, index: &Arc<T::Index>) -> bool {
        Arc::ptr_eq(&self.index, index)
    }

    pub(super) fn shares(&self, other: &Self) -> bool {
        self.is(&other.index)
    }
}

impl<T: HistoryEntry> From<&SharedHistory<T>> for HistoryIndex<T> {
    fn from(history: &SharedHistory<T>) -> Self {
        let index = history.index();
        let stored = OnceLock::new();
        // A list that named an Issue twice is stored settled.
        if T::count(&index) == history.len() {
            let _ = stored.set(history.clone());
        }
        Self { index, stored }
    }
}

impl<T: HistoryEntry> From<Arc<T::Index>> for HistoryIndex<T> {
    fn from(index: Arc<T::Index>) -> Self {
        Self {
            index,
            stored: OnceLock::new(),
        }
    }
}

impl<T: HistoryEntry> Default for HistoryIndex<T> {
    fn default() -> Self {
        Arc::<T::Index>::default().into()
    }
}

impl<T: HistoryEntry> Clone for HistoryIndex<T> {
    fn clone(&self) -> Self {
        Self {
            index: Arc::clone(&self.index),
            stored: self.stored.clone(),
        }
    }
}

impl<T: HistoryEntry> std::fmt::Debug for HistoryIndex<T>
where
    T::Index: std::fmt::Debug,
{
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.index.fmt(formatter)
    }
}

impl<T: HistoryEntry> PartialEq for HistoryIndex<T>
where
    T::Index: PartialEq,
{
    fn eq(&self, other: &Self) -> bool {
        self.is(&other.index) || self.index == other.index
    }
}

impl<T: HistoryEntry> Eq for HistoryIndex<T> where T::Index: Eq {}

impl<T: HistoryEntry> Deref for HistoryIndex<T> {
    type Target = T::Index;

    fn deref(&self) -> &T::Index {
        &self.index
    }
}

impl<T: HistoryEntry> DerefMut for HistoryIndex<T> {
    fn deref_mut(&mut self) -> &mut T::Index {
        self.stored = OnceLock::new();
        Arc::make_mut(&mut self.index)
    }
}

impl<T: HistoryEntry> Serialize for HistoryIndex<T>
where
    T::Index: Serialize,
{
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.index.serialize(serializer)
    }
}

impl<'de, T: HistoryEntry> Deserialize<'de> for HistoryIndex<T>
where
    T::Index: Deserialize<'de>,
{
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        T::Index::deserialize(deserializer).map(|index| Arc::new(index).into())
    }
}

/// What the record holds in place of the four collections.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryRef {
    project: String,
    sha256: String,
    /// Zero entries have no file.
    entries: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClosedHistory {
    closure_records: SharedHistory<IssueClosureRecord>,
    completion_records: SharedHistory<IssueCompletionRecord>,
    merged_issues: SharedHistory<u64>,
    merged_issue_settlements: SharedHistory<MergedIssueSettlement>,
}

impl ClosedHistory {
    fn entries(&self) -> usize {
        self.closure_records.len()
            + self.completion_records.len()
            + self.merged_issues.len()
            + self.merged_issue_settlements.len()
    }

    fn is_same_as(&self, other: &Self) -> bool {
        self.closure_records.is_same_as(&other.closure_records)
            && self
                .completion_records
                .is_same_as(&other.completion_records)
            && self.merged_issues.is_same_as(&other.merged_issues)
            && self
                .merged_issue_settlements
                .is_same_as(&other.merged_issue_settlements)
    }

    /// Make this history durable for `project` and say how a record names it.
    ///
    /// The file is written before the record that names it, and only when no
    /// file holds the same content yet.
    pub(crate) fn store(&self, project: &str) -> io::Result<serde_json::Value> {
        if let Some(known) =
            remembered(|(name, history)| name.project == project && history.is_same_as(self))
        {
            if known.0.entries == 0 || history_path(project, &known.0.sha256)?.try_exists()? {
                return serde_json::to_value(known.0).map_err(io::Error::other);
            }
        }
        let content = serde_json::to_vec(self).map_err(io::Error::other)?;
        let name = HistoryRef {
            project: project.into(),
            sha256: format!("{:x}", Sha256::digest(&content)),
            entries: self.entries(),
        };
        if name.entries > 0 {
            let path = history_path(project, &name.sha256)?;
            if !path.try_exists()? {
                #[cfg(test)]
                HISTORY_WRITES.set(HISTORY_WRITES.get() + 1);
                durable_atomic_write(&path, &content)?;
            }
        }
        remember(name.clone(), self.clone());
        serde_json::to_value(name).map_err(io::Error::other)
    }

    fn load(name: HistoryRef) -> io::Result<Self> {
        if name.entries == 0 {
            return Ok(Self::default());
        }
        if let Some((_, history)) = remembered(|(known, _)| *known == name) {
            return Ok(history);
        }
        let path = history_path(&name.project, &name.sha256)?;
        let content = fs::read(&path).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "The closed Issue history {} is unreadable: {error}",
                    path.display()
                ),
            )
        })?;
        if format!("{:x}", Sha256::digest(&content)) != name.sha256 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("The closed Issue history {} was changed", path.display()),
            ));
        }
        let history: Self = serde_json::from_slice(&content)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        remember(name, history.clone());
        Ok(history)
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static HISTORY_WRITES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

type Remembered = (HistoryRef, ClosedHistory);

static HISTORIES: Mutex<Vec<Remembered>> = Mutex::new(Vec::new());

fn remembered(wanted: impl Fn(&Remembered) -> bool) -> Option<Remembered> {
    let mut histories = HISTORIES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let found = histories.iter().position(wanted)?;
    let entry = histories.remove(found);
    histories.push(entry.clone());
    Some(entry)
}

fn remember(name: HistoryRef, history: ClosedHistory) {
    let mut histories = HISTORIES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    histories.retain(|(known, _)| *known != name);
    if histories.len() >= REMEMBERED {
        histories.remove(0);
    }
    histories.push((name, history));
}

fn directory(project: &str) -> io::Result<std::path::PathBuf> {
    gwt_core::repo_hash::ProjectKey::parse(project)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error.to_string()))?;
    Ok(gwt_core::paths::gwt_projects_dir()
        .join(project)
        .join("project-state")
        .join(DIRECTORY))
}

fn history_path(project: &str, sha256: &str) -> io::Result<std::path::PathBuf> {
    if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "The closed Issue history name is not a content hash",
        ));
    }
    Ok(directory(project)?.join(format!("{sha256}.json")))
}

/// Keep the record as it was before its history moved out (one generation).
pub(crate) fn keep_before_split(project: &str, record: &str) -> io::Result<()> {
    durable_atomic_write(&directory(project)?.join(BEFORE_SPLIT), record.as_bytes())
}

fn name_in(record: &str) -> io::Result<Option<HistoryRef>> {
    let fields: BTreeMap<String, &serde_json::value::RawValue> =
        serde_json::from_str(record).map_err(io::Error::other)?;
    fields
        .get(HISTORY_FIELD)
        .map(|name| serde_json::from_str(name.get()).map_err(io::Error::other))
        .transpose()
}

/// Whether a stored record names its closed history instead of holding it.
pub(crate) fn is_split(record: &str) -> io::Result<bool> {
    Ok(name_in(record)?.is_some())
}

/// The histories a commit names, for the cleanup after it.
pub(crate) struct CommittedHistories {
    /// What it names and what the record it replaces named.
    kept: Vec<String>,
    /// What the record it replaces named, when this commit names another.
    superseded: Option<String>,
}

pub(crate) fn histories_of_commit(
    replaced: &str,
    committed: &str,
) -> io::Result<CommittedHistories> {
    let file = |record| -> io::Result<_> {
        Ok(name_in(record)?
            .filter(|name| name.entries > 0)
            .map(|name| format!("{}.json", name.sha256)))
    };
    let (replaced, committed) = (file(replaced)?, file(committed)?);
    Ok(CommittedHistories {
        superseded: replaced.clone().filter(|_| replaced != committed),
        kept: replaced.into_iter().chain(committed).collect(),
    })
}

/// When this process last looked for superseded histories, by project folder.
static COLLECTED: Mutex<BTreeMap<std::path::PathBuf, std::time::Instant>> =
    Mutex::new(BTreeMap::new());

/// Drop the histories that no generation of this project has named for a while.
///
/// A commit that keeps the history it replaces has nothing new to drop, so it
/// looks only when the last look is long enough ago.
pub(crate) fn collect_superseded(project: &str, commit: &CommittedHistories) -> io::Result<()> {
    let directory = directory(project)?;
    if let Some(superseded) = &commit.superseded {
        // Its readers opened the record until now, however old the file is.
        fs::File::options()
            .write(true)
            .open(directory.join(superseded))?
            .set_modified(std::time::SystemTime::now())?;
    }
    {
        let mut collected = COLLECTED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let due = collected
            .get(&directory)
            .is_none_or(|last| last.elapsed() > SUPERSEDED_FOR);
        if commit.superseded.is_none() && !due {
            return Ok(());
        }
        collected.insert(directory.clone(), std::time::Instant::now());
    }
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let file = entry.file_name().to_string_lossy().into_owned();
        let is_history = file.len() == 69 && file.ends_with(".json");
        let superseded = entry
            .metadata()?
            .modified()?
            .elapsed()
            .is_ok_and(|age| age > SUPERSEDED_FOR);
        if is_history && superseded && !commit.kept.contains(&file) {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

impl IssueMonitorPrefs {
    pub(crate) fn take_closed_history(&mut self) -> ClosedHistory {
        ClosedHistory {
            closure_records: std::mem::take(&mut self.closure_records),
            completion_records: std::mem::take(&mut self.completion_records),
            merged_issues: std::mem::take(&mut self.merged_issues),
            merged_issue_settlements: std::mem::take(&mut self.merged_issue_settlements),
        }
    }

    fn put_closed_history(&mut self, history: ClosedHistory) {
        self.closure_records = history.closure_records;
        self.completion_records = history.completion_records;
        self.merged_issues = history.merged_issues;
        self.merged_issue_settlements = history.merged_issue_settlements;
    }

    /// Read a stored record, following its closed history when it names one.
    pub(crate) fn from_stored(mut record: serde_json::Value) -> Result<Self, serde_json::Error> {
        use serde::de::Error;
        let name = record
            .as_object_mut()
            .and_then(|fields| fields.remove(HISTORY_FIELD));
        let split = record["schema_version"] == SPLIT_HISTORY_SCHEMA_VERSION;
        if split != name.is_some() {
            return Err(serde_json::Error::custom(
                "Issues preferences and their closed history disagree",
            ));
        }
        let Some(name) = name else {
            return serde_json::from_value(record);
        };
        record["schema_version"] = 2.into();
        let mut prefs: Self = serde_json::from_value(record)?;
        prefs.put_closed_history(
            ClosedHistory::load(serde_json::from_value(name)?)
                .map_err(serde_json::Error::custom)?,
        );
        Ok(prefs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_registry::{move_closed_histories_out, restore_closed_histories};

    const NOW: &str = "2026-12-25T00:00:00Z";

    /// One enrolled project whose record holds what the release before this
    /// one wrote.
    fn enrolled_project() -> (std::path::PathBuf, std::path::PathBuf) {
        let root = gwt_core::paths::gwt_home().join("repo");
        fs::create_dir_all(&root).unwrap();
        let path = issue_monitor_prefs_path_for_repo_path(&root);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut seed = serde_json::to_value(IssueMonitorPrefs::default()).unwrap();
        seed["agent_roster"] = serde_json::json!({"schema_version":1,"revision":1,"members":[{
            "agent_member_id":"a4263a32-14e9-4bb0-ab78-ec3d4816e811", "agent_id":"codex",
            "name":"Cedar", "enabled":true, "created_at":"2026-10-01T00:00:00Z"
        }]});
        let seed = serde_json::to_string_pretty(&seed).unwrap();
        fs::write(&path, &seed).unwrap();
        fs::write(path.with_extension("committed.json"), &seed).unwrap();
        crate::agent_registry::ensure_active_for_project(&root).unwrap();
        (root, path)
    }

    fn closed(issue_number: u64) -> IssueClosureRecord {
        IssueClosureRecord {
            issue_number,
            generation: 1,
            state: IssueClosureState::Closed,
            evidence: IssueClosureEvidence::ExplicitRevision,
            issue_updated_at: Some(NOW.into()),
            reopened_after_close: false,
        }
    }

    fn settled(issue_number: u64) -> MergedIssueSettlement {
        MergedIssueSettlement {
            issue_number,
            pr_number: issue_number + 1_000,
            merge_sha: Some(format!("{issue_number:040x}")),
            action: MergedIssueSettlementAction::Close { delegated: false },
            settled_at: NOW.into(),
            verification_declaration: None,
        }
    }

    fn completed(issue_number: u64) -> IssueCompletionRecord {
        IssueCompletionRecord {
            generation: 1,
            ..IssueCompletionRecord::legacy(issue_number)
        }
    }

    fn close_issues(path: &Path, numbers: std::ops::Range<u64>) -> IssueMonitorPrefs {
        try_mutate_issue_monitor_prefs(path, |prefs| {
            prefs.closure_records = numbers.clone().map(closed).collect();
            prefs.completion_records = numbers.clone().map(completed).collect();
            prefs.merged_issues = numbers.clone().collect();
            prefs.merged_issue_settlements = numbers.clone().map(settled).collect();
            Ok(())
        })
        .unwrap()
        .0
    }

    fn histories(path: &Path) -> Vec<String> {
        let mut names = fs::read_dir(path.with_file_name(DIRECTORY))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.len() == 69)
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    // SPEC issue-monitor-history-separation AC-002, AC-003.
    #[test]
    fn a_closed_history_moves_out_and_back_without_changing_what_is_read() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let (_, path) = enrolled_project();
        let before = close_issues(&path, 1..40);
        let whole = fs::read_to_string(&path).unwrap();
        assert!(!is_split(&whole).unwrap());

        assert_eq!(move_closed_histories_out().unwrap(), 1);
        assert_eq!(move_closed_histories_out().unwrap(), 0, "it moves once");
        let split = fs::read_to_string(&path).unwrap();
        for field in FIELDS {
            assert!(!split.contains(&format!("\"{field}\"")), "{field}");
        }
        assert_eq!(histories(&path).len(), 1);
        assert_eq!(
            fs::read_to_string(path.with_file_name(DIRECTORY).join(BEFORE_SPLIT)).unwrap(),
            whole,
            "the record from before the move is kept"
        );
        assert_eq!(load_issue_monitor_prefs(&path).unwrap(), before);

        // Another process reads it from disk, not from what this one holds.
        HISTORIES.lock().unwrap().clear();
        assert_eq!(load_issue_monitor_prefs(&path).unwrap(), before);

        restore_closed_histories().unwrap();
        let restored = fs::read_to_string(&path).unwrap();
        assert!(!is_split(&restored).unwrap());
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&restored).unwrap(),
            serde_json::from_str::<serde_json::Value>(&whole).unwrap()
        );
        assert_eq!(load_issue_monitor_prefs(&path).unwrap(), before);
    }

    // AC-003: a gwt from before the move must not read an empty history.
    #[test]
    fn an_older_reader_refuses_a_record_whose_history_moved_out() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let (_, path) = enrolled_project();
        close_issues(&path, 1..3);
        move_closed_histories_out().unwrap();
        // Before this change every reader decoded the record this way.
        let error = serde_json::from_str::<IssueMonitorPrefs>(&fs::read_to_string(&path).unwrap())
            .unwrap_err();
        assert!(error.is_data(), "{error}");
        assert!(error.to_string().contains("schema mismatch"), "{error}");
    }

    #[test]
    fn a_missing_or_changed_history_refuses_the_record_instead_of_reading_it_empty() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let (_, path) = enrolled_project();
        close_issues(&path, 1..3);
        move_closed_histories_out().unwrap();
        let record = fs::read_to_string(&path).unwrap();
        let file = path.with_file_name(DIRECTORY).join(&histories(&path)[0]);
        let read = || {
            HISTORIES.lock().unwrap().clear();
            crate::update_settings::decode_project_prefs(&record)
        };
        assert_eq!(read().unwrap().closure_records.len(), 2);
        let content = fs::read(&file).unwrap();
        fs::write(&file, b"{}").unwrap();
        assert!(read().unwrap_err().to_string().contains("was changed"));
        fs::remove_file(&file).unwrap();
        assert!(read().unwrap_err().to_string().contains("unreadable"));
        fs::write(&file, content).unwrap();
        assert_eq!(read().unwrap().closure_records.len(), 2);
    }

    // AC-002: what a reopened or delivered Issue decides on is unchanged.
    #[test]
    fn a_reopened_and_a_settled_issue_read_the_same_after_the_move() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let (_, path) = enrolled_project();
        close_issues(&path, 1..6);
        let decisions = || {
            HISTORIES.lock().unwrap().clear();
            let prefs = load_issue_monitor_prefs(&path).unwrap();
            let mut monitor = IssueMonitorState::with_prefs(Default::default(), prefs);
            monitor.record_reopened(2, Some("2026-12-25T01:00:00Z".into()));
            (
                monitor.issue_is_closed(1),
                monitor.issue_reopened_after_close(2),
                monitor.issue_is_closed(2),
                monitor.merged_issue_settlement(3).cloned(),
                monitor.prefs(),
            )
        };
        let before = decisions();
        assert_eq!((before.0, before.1, before.2), (true, true, false));
        assert_eq!(before.3, Some(settled(3)));
        move_closed_histories_out().unwrap();
        assert_eq!(decisions(), before);
    }

    // AC-001: a save whose history did not change neither encodes nor writes
    // it, and one that did writes it once.
    #[test]
    fn only_a_changed_history_is_written() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let (_, path) = enrolled_project();
        let mut sizes = Vec::new();
        for closed_issues in [100, 1_000] {
            close_issues(&path, 1..closed_issues);
            move_closed_histories_out().unwrap();
            HISTORY_WRITES.set(0);
            for scan in 0..3 {
                try_mutate_issue_monitor_prefs(&path, |prefs| {
                    let mut monitor =
                        IssueMonitorState::with_prefs(Default::default(), prefs.clone());
                    monitor.last_scan_at = Some(format!("2026-12-25T00:00:0{scan}Z"));
                    *prefs = monitor.prefs();
                    Ok(())
                })
                .unwrap();
            }
            assert_eq!(HISTORY_WRITES.get(), 0);
            sizes.push(fs::metadata(&path).unwrap().len());
            try_mutate_issue_monitor_prefs(&path, |prefs| {
                prefs.closure_records.push(closed(9_999));
                Ok(())
            })
            .unwrap();
            assert_eq!(HISTORY_WRITES.get(), 1);
        }
        assert!(
            sizes[1] < sizes[0] + 64,
            "ten times the history leaves the record as it was: {sizes:?}"
        );
    }

    #[test]
    fn a_superseded_history_goes_only_after_its_readers_are_done() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let (_, path) = enrolled_project();
        close_issues(&path, 1..3);
        move_closed_histories_out().unwrap();
        let close = |issue| {
            try_mutate_issue_monitor_prefs(&path, |prefs| {
                prefs.closure_records.push(closed(issue));
                Ok(())
            })
            .unwrap();
        };
        close(50);
        close(51);
        assert_eq!(histories(&path).len(), 3, "recent ones stay");
        let long_ago = std::time::SystemTime::now() - 2 * SUPERSEDED_FOR;
        for name in histories(&path) {
            fs::File::options()
                .write(true)
                .open(path.with_file_name(DIRECTORY).join(name))
                .unwrap()
                .set_modified(long_ago)
                .unwrap();
        }
        close(52);
        assert_eq!(
            histories(&path).len(),
            2,
            "the committed one and the one it replaced"
        );
        // Its grace began when it was replaced, not when it was written.
        close(53);
        assert_eq!(histories(&path).len(), 3);
        // A save that leaves the history as it is drops what became due.
        for name in histories(&path) {
            fs::File::options()
                .write(true)
                .open(path.with_file_name(DIRECTORY).join(name))
                .unwrap()
                .set_modified(long_ago)
                .unwrap();
        }
        let save_a_setting = |label: &str| {
            try_mutate_issue_monitor_prefs(&path, |prefs| {
                prefs.allowed_labels = vec![label.to_string()];
                Ok(())
            })
            .unwrap();
        };
        save_a_setting("one");
        assert_eq!(histories(&path).len(), 3, "it looked a moment ago");
        COLLECTED.lock().unwrap().clear();
        save_a_setting("two");
        assert_eq!(histories(&path).len(), 1);
        assert!(path.with_file_name(DIRECTORY).join(BEFORE_SPLIT).is_file());
        assert_eq!(
            load_issue_monitor_prefs(&path)
                .unwrap()
                .closure_records
                .len(),
            6
        );
    }

    // AC-008: ten times the history gives a save nothing more to clear.
    #[test]
    fn a_save_clears_only_the_closed_issues_it_still_holds() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let (_, path) = enrolled_project();
        let clears = [100, 1_000].map(|closed_issues| {
            close_issues(&path, 1..closed_issues);
            let mut monitor = IssueMonitorState::with_prefs(
                Default::default(),
                load_issue_monitor_prefs(&path).unwrap(),
            );
            monitor.record_candidate(open_issue(1_000_001));
            HISTORY_CLEARS.set(0);
            try_mutate_issue_monitor_prefs(&path, |prefs| {
                monitor.rebase_daemon_driver_prefs(prefs);
                *prefs = IssueMonitorState::with_prefs(Default::default(), prefs.clone()).prefs();
                Ok(())
            })
            .unwrap();
            HISTORY_CLEARS.get()
        });
        assert_eq!(clears, [0, 0]);
    }

    // AC-002, AC-008: leaving out the Issues that nothing current names ends
    // in the state that clearing every closed Issue ends in.
    #[test]
    fn clearing_only_what_is_held_ends_as_clearing_the_whole_history_does() {
        let at = || NOW.to_string();
        // One Issue for each collection a close or a completion clears.
        type Hold = fn(&mut IssueMonitorState, u64);
        let holds: [Hold; 20] = [
            |state, issue| state.queue.push_back(issue),
            |state, issue| state.active_launches.push(issue),
            |state, issue| state.record_candidate(open_issue(issue)),
            |state, issue| {
                state.failed_issues.insert(issue, "it broke".into());
            },
            |state, issue| {
                state
                    .autonomous_records
                    .insert(issue, AutonomousIssueRecord::new(issue));
            },
            |state, issue| {
                state.pending_launches.push_back(IssueMonitorLaunchRequest {
                    issue_number: issue,
                    branch_name: format!("work/issue-{issue}"),
                    linked_issue_kind: Default::default(),
                    delivery_id: None,
                    launch_session_strategy: Default::default(),
                    reservation_id: None,
                });
            },
            |state, issue| {
                state
                    .pending_launch_deliveries
                    .push_back(PendingIssueMonitorLaunchDelivery {
                        agent_member_id: None,
                        dependency_observations: Vec::new(),
                        delivery_id: format!("delivery-{issue}"),
                        issue_number: issue,
                        environment_switch: None,
                        branch_name: format!("work/issue-{issue}"),
                        linked_issue_kind: Default::default(),
                        claim_id: format!("claim-{issue}"),
                        claim_owner: "owner".into(),
                        materializer_id: None,
                        materializer_pid: None,
                        materializer_window_id: None,
                        materialized_window_id: None,
                        workspace_durable_window_id: None,
                        launch_session_strategy: Default::default(),
                        created_at: NOW.into(),
                        requeue_reason: None,
                        bundle: Vec::new(),
                    });
            },
            |state, issue| {
                state
                    .pending_review_dispatches
                    .push_back(AutonomousReviewDispatch {
                        issue_number: issue,
                        pr_number: issue,
                        reviewed_sha: "abc".into(),
                        required_criteria: Vec::new(),
                        criterion_texts: Vec::new(),
                        diff: String::new(),
                        merged_evidence: None,
                        linked_issue_kind: Default::default(),
                        slice: None,
                        design: None,
                    });
            },
            |state, issue| {
                state
                    .queued_launch_session_strategies
                    .insert(issue, IssueMonitorLaunchSessionStrategy::FreshRequired);
            },
            |state, issue| {
                state
                    .pending_effects
                    .push(PendingIssueMonitorEffect::prepared(
                        format!("settle:{issue}"),
                        0,
                        IssueMonitorEffectPayload::RenewClaim {
                            issue_number: issue,
                            claim_id: format!("claim-{issue}"),
                            owner: "owner".into(),
                            generation_id: "generation".into(),
                            ttl_secs: 900,
                        },
                    ));
            },
            |state, issue| {
                state
                    .missing_window_observations
                    .insert(issue, ("window".into(), NOW.into()));
            },
            |state, issue| {
                state
                    .launch_bindings
                    .insert(format!("bound-{issue}"), issue);
            },
            |state, issue| {
                state.launching_claimed_at.insert(issue, NOW.into());
            },
            |state, issue| {
                state
                    .launched_windows
                    .insert(issue, format!("window-{issue}"));
            },
            |state, issue| {
                state
                    .launched_claims
                    .insert(issue, format!("claim-{issue}"));
            },
            |state, issue| {
                state
                    .launched_branches
                    .insert(issue, format!("work/issue-{issue}"));
            },
            |state, issue| {
                state
                    .failed_windows
                    .insert(issue, format!("window-{issue}"));
            },
            |state, issue| {
                state.failed_launch_started_at.insert(issue, NOW.into());
            },
            |state, issue| {
                state
                    .pending_autonomous_notices
                    .push_back(AutonomousNotice {
                        notification_transition_id: None,
                        notification_transition: None,
                        level: "info".into(),
                        issue_number: issue,
                        message: "done".into(),
                    });
            },
            |state, issue| {
                state
                    .terminal_queues
                    .entry(crate::process::current_hostname())
                    .or_default()
                    .entries
                    .push(IssueMonitorTerminalQueueEntry {
                        number: issue,
                        queued_at: NOW.into(),
                        ..Default::default()
                    });
            },
        ];
        for last_error in [None, Some("issue #2004: it broke"), Some("offline")] {
            for hold_open_failure in [false, true] {
                let mut state = IssueMonitorState::new(Default::default());
                for (issue, hold) in (2_001..).zip(holds) {
                    hold(&mut state, issue);
                    // The same thing about an Issue that is still open.
                    hold(&mut state, issue + 1_000);
                }
                if !hold_open_failure {
                    state.failed_issues.remove(&3_004);
                }
                state.released_failures.insert(
                    2_100,
                    IssueMonitorReleasedFailure {
                        issue_number: 2_100,
                        release_version: 1,
                        released_at: at(),
                        reason: "again".into(),
                        attempts_before: 1,
                        attempts_after: 0,
                        operator_requested: false,
                        retry_record: None,
                    },
                );
                state.last_error = last_error.map(str::to_string);
                let history: Vec<u64> = (1..40).chain(2_001..2_101).collect();

                let mut closing = state.clone();
                closing.closure_records =
                    (&SharedHistory::from(history.iter().copied().map(closed).collect::<Vec<_>>()))
                        .into();
                let mut one_by_one = closing.clone();
                for issue in &history {
                    one_by_one.clear_closed_issue_current_state(*issue);
                }
                closing.apply_closed_issue_facts();
                assert_eq!(closing, one_by_one, "closed, {last_error:?}");
                assert_ne!(closing.queue, state.queue);

                let mut completing = state.clone();
                completing.merged_issues = (&SharedHistory::from(history.clone())).into();
                let mut one_by_one = completing.clone();
                for issue in &history {
                    one_by_one.apply_merged_terminal_state(*issue);
                }
                completing.apply_merged_terminal_states();
                assert_eq!(completing, one_by_one, "completed, {last_error:?}");
                assert_ne!(completing.queue, state.queue);
            }
        }
    }

    /// AC-001. Run with `--ignored --nocapture`, in release, on the host the
    /// numbers are for.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn measure_a_transaction_against_the_number_of_closed_issues() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for beside in [false, true] {
            for closed_issues in [1_000, 10_000] {
                let home = tempfile::tempdir().unwrap();
                let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
                let (_, path) = enrolled_project();
                let prefs = close_issues(&path, 1..closed_issues);
                if beside {
                    move_closed_histories_out().unwrap();
                }
                let mut monitor = IssueMonitorState::with_prefs(Default::default(), prefs);
                for issue in 0..OPEN_ISSUES {
                    monitor.record_candidate(open_issue(1_000_000 + issue));
                }
                let mut phases: [Vec<std::time::Duration>; 6] = Default::default();
                // Two processes, so the one that starts cold leaves alone what
                // the running one holds.
                for save in 0..30 {
                    try_mutate_issue_monitor_prefs(&path, |prefs| {
                        prefs.last_scan_at = Some(format!("2026-12-24T00:00:{save:02}Z"));
                        Ok(())
                    })
                    .unwrap();
                    // A thread of its own holds nothing read before.
                    HISTORIES.lock().unwrap().clear();
                    let (read, prefs) = std::thread::scope(|scope| {
                        scope
                            .spawn(|| {
                                let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
                                let began = std::time::Instant::now();
                                let prefs = load_issue_monitor_prefs(&path).unwrap();
                                (began.elapsed(), prefs)
                            })
                            .join()
                            .unwrap()
                    });
                    phases[0].push(read);
                    let began = std::time::Instant::now();
                    drop(IssueMonitorState::with_prefs(Default::default(), prefs));
                    phases[1].push(began.elapsed());
                }
                // The loop the daemon and the app run, on what they hold.
                for scan in 0..30 {
                    let began = std::time::Instant::now();
                    try_mutate_issue_monitor_prefs(&path, |prefs| {
                        phases[2].push(began.elapsed());
                        let began = std::time::Instant::now();
                        monitor.rebase_daemon_driver_prefs(prefs);
                        phases[3].push(began.elapsed());
                        monitor.last_scan_at = Some(format!("2026-12-25T00:00:{scan:02}Z"));
                        *prefs = monitor.prefs();
                        phases[4].push(began.elapsed());
                        Ok(())
                    })
                    .unwrap();
                    phases[5].push(began.elapsed());
                }
                let median = phases.map(|mut phase| {
                    phase.sort();
                    phase[phase.len() / 2].as_secs_f64() * 1000.0
                });
                println!(
                    "beside={beside} closed={closed_issues} open={OPEN_ISSUES} record={}B \
                     | new process: read={:.2}ms state={:.2}ms \
                     | held state: read={:.2}ms rebase={:.2}ms rebase+prefs={:.2}ms total={:.2}ms",
                    fs::metadata(&path).unwrap().len(),
                    median[0],
                    median[1],
                    median[2],
                    median[3],
                    median[4],
                    median[5],
                );
            }
        }
    }

    const OPEN_ISSUES: u64 = 200;

    fn open_issue(number: u64) -> IssueMonitorIssue {
        IssueMonitorIssue {
            number,
            author_login: None,
            title: format!("Issue {number}"),
            labels: vec!["bug".into()],
            state: IssueMonitorIssueState::Open,
            body: Some("- [ ] AC-1: it works".into()),
            url: None,
            readiness: Default::default(),
            updated_at: Some(NOW.into()),
        }
    }
}
