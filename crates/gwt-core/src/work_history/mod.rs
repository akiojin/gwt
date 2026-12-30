//! Work history taken in by what was added (Issue #8150,
//! the `work-history-intake` spec).
//!
//! Every accepted event is stored once in an append-only corpus. A ledger
//! says which source holds which event. A pass compares only the sources that
//! moved, and folds again only the Works their difference concerns. A source
//! that vanishes changes where a Work can be found, never its history.

mod corpus;
mod fold;
mod ledger;
mod local_log;
#[cfg(test)]
mod tests;

use std::{
    cell::OnceCell,
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, MutexGuard, OnceLock, PoisonError,
    },
};

pub use corpus::EntryId;
use corpus::{Corpus, CorpusStamp};
use fs2::FileExt;
use ledger::{Contents, Ledger, Source};
pub use ledger::{EntrySet, SourcePlace};

use crate::{
    error::{GwtError, Result},
    timestamp::UtcTimestamp,
    workspace_projection::{WorkItemsFoldBase, WorkItemsProjection},
};

/// Beside the Works a corpus and its ledger belong to.
const DIR: &str = "work-history";
const CORPUS_FILE: &str = "events.jsonl";
const LEDGER_FILE: &str = "ledger";
const CONTENTS_FILE: &str = "contents.json";
const LOCK_FILE: &str = "lock";
const BACKUP_DIR: &str = "before-first-write";
/// Publications repeated after a concurrent Works writer.
const PUBLICATION_RETRIES: usize = 3;
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn sync_directory(path: &Path) {
    #[cfg(unix)]
    if let Err(error) = fs::File::open(path).and_then(|dir| dir.sync_all()) {
        tracing::debug!(%error, path = %path.display(), "work history: directory sync failed");
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Make the next pass start from the sources and the corpus again, because
/// somebody replaced the Works as a whole.
pub(crate) fn forget_ledger(works_path: &Path) -> std::io::Result<()> {
    match fs::remove_file(works_path.with_file_name(DIR).join(LEDGER_FILE)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Whether the stored Works must be recovered from complete sources first:
/// they cannot be read, or their close proof is lost.
pub fn works_need_recovery(works_path: &Path, close_log: &Path) -> Result<bool> {
    WorkItemsFoldBase::needs_recovery(works_path, close_log)
}

/// What one pass did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkHistoryReport {
    /// Events the projection gained; at least one when it changed at all.
    pub applied: usize,
    /// Works folded again, whether or not that changed them.
    pub refolded: usize,
    /// Every Work was folded, because there was nothing to build on.
    pub rebuilt: bool,
    pub sources: usize,
    /// Bytes the corpus and the ledger occupy.
    pub bytes: u64,
    /// Bytes this pass wrote to them.
    pub bytes_written: u64,
}

/// One project's Work history, held by one writer at a time.
pub struct WorkHistory {
    dir: PathBuf,
    works_path: PathBuf,
    ledger: Ledger,
    corpus: Option<Corpus>,
    /// Read when a source moved; most passes never need it.
    contents: OnceCell<Contents>,
    contents_changed: bool,
    /// Every source this pass moved, as it was before.
    moved: BTreeMap<String, Option<Source>>,
    changed: bool,
    numbering: u64,
    _lock: WriterLock,
}

/// The corpus that this process last published for each history, and the number
/// of its numbering.
fn numberings() -> MutexGuard<'static, HashMap<PathBuf, (CorpusStamp, u64)>> {
    static NUMBERINGS: OnceLock<Mutex<HashMap<PathBuf, (CorpusStamp, u64)>>> = OnceLock::new();
    let numberings = NUMBERINGS.get_or_init(Default::default);
    numberings.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether the corpus that this pass begins with is the one that this process
/// published last. A pass that is not published leaves no numbering behind: the
/// next one may give the same numbers to other events.
fn numbering_of(dir: &Path, corpus: &CorpusStamp) -> u64 {
    match numberings().remove(dir) {
        Some((published, numbering)) if published == *corpus => numbering,
        _ => new_numbering(),
    }
}

fn new_numbering() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    LAST.fetch_add(1, Ordering::Relaxed) + 1
}

/// Released by hand: a child process another thread is just starting shares
/// the descriptor for a moment, and closing ours would leave the lock to it.
struct WriterLock(fs::File);

impl Drop for WriterLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.0);
    }
}

impl WorkHistory {
    /// `None`: another process is taking the history in right now.
    pub fn open(works_path: &Path) -> Result<Option<Self>> {
        let dir = works_path.with_file_name(DIR);
        fs::create_dir_all(&dir)?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(LOCK_FILE))?;
        if let Err(error) = lock.try_lock_exclusive() {
            if error.kind() == fs2::lock_contended_error().kind() {
                return Ok(None);
            }
            return Err(error.into());
        }
        let corpus_path = dir.join(CORPUS_FILE);
        let ledger = Ledger::load(&dir.join(LEDGER_FILE)).filter(|ledger| {
            fs::metadata(&corpus_path).map_or(0, |metadata| metadata.len())
                >= ledger.corpus.bytes as u64
        });
        let ledger = ledger.unwrap_or_default();
        let mut history = Self {
            numbering: numbering_of(&dir, &ledger.corpus),
            dir,
            works_path: works_path.to_path_buf(),
            corpus: None,
            contents: OnceCell::new(),
            contents_changed: false,
            changed: false,
            moved: BTreeMap::new(),
            ledger,
            _lock: WriterLock(lock),
        };
        if history.ledger.corpus.sha256.is_empty() {
            // No ledger: every source is read again, but events whose source
            // is gone are only in the corpus.
            history.corpus = Some(Corpus::salvage(corpus_path)?);
            history.changed = true;
        }
        history.reread_rejected();
        Ok(Some(history))
    }

    /// Another version may read what this one, or its predecessor, could not.
    fn reread_rejected(&mut self) {
        if self.ledger.rejected.is_empty() || self.ledger.rejected_by == VERSION {
            return;
        }
        for key in std::mem::take(&mut self.ledger.rejected) {
            self.contents_mut().0.remove(&key);
        }
        for source in self.ledger.sources.values_mut() {
            source.revision.clear();
        }
        self.changed = true;
    }

    fn corpus(&mut self) -> Result<&mut Corpus> {
        if self.corpus.is_none() {
            let loaded = Corpus::load(self.dir.join(CORPUS_FILE), &self.ledger.corpus);
            if loaded.is_none() {
                // The next pass starts from the sources and what is readable.
                let _ = fs::remove_file(self.dir.join(LEDGER_FILE));
            }
            self.corpus = Some(loaded.ok_or_else(|| {
                GwtError::Other("work history corpus does not match its ledger".into())
            })?);
        }
        Ok(self.corpus.as_mut().expect("loaded above"))
    }

    /// Whether `name` is recorded at `revision` in the same place.
    pub fn is_current(&self, name: &str, revision: &str, place: &SourcePlace) -> bool {
        self.ledger
            .sources
            .get(name)
            .is_some_and(|source| source.revision == revision && source.place == *place)
    }

    /// Directory for what discovery wants to keep beside the ledger.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Note the state of the complete engine. It folds only what its sources
    /// still hold, so Works it wrote since are folded again.
    pub fn observe_complete_engine(&mut self, state: String) {
        if self.ledger.complete_engine != state {
            self.ledger.complete_engine = state;
            self.ledger.fold_version = None;
            self.changed = true;
        }
    }

    pub fn revisions(&self) -> impl Iterator<Item = (&str, &str)> {
        self.ledger
            .sources
            .iter()
            .map(|(name, source)| (name.as_str(), source.revision.as_str()))
    }

    pub fn source_names(&self) -> impl Iterator<Item = &str> {
        self.ledger.sources.keys().map(String::as_str)
    }

    /// The events of content that was read before, by its identity.
    pub fn content(&self, key: &str) -> Option<&[EntryId]> {
        self.contents().0.get(key).map(Vec::as_slice)
    }

    fn contents(&self) -> &Contents {
        self.contents
            .get_or_init(|| Contents::load(&self.dir.join(CONTENTS_FILE), &self.ledger.contents))
    }

    fn contents_mut(&mut self) -> &mut Contents {
        self.contents();
        self.contents_changed = true;
        self.changed = true;
        self.contents.get_mut().expect("loaded above")
    }

    /// Two passes with the same numbering mean the same event by an
    /// [`EntryId`], and none came to share its shard name in between. It never
    /// outlives the process.
    pub fn numbering(&self) -> u64 {
        self.numbering
    }

    /// How many events the corpus holds.
    pub fn event_count(&mut self) -> Result<usize> {
        Ok(self.corpus()?.len())
    }

    /// Take in the event of a shard file. The file's name finds it again, so
    /// nothing else is kept. `None`: nobody here can read the event.
    pub fn add_shard(&mut self, line: &str) -> Result<Option<EntryId>> {
        self.changed = true;
        self.insert(line)
    }

    fn insert(&mut self, line: &str) -> Result<Option<EntryId>> {
        let corpus = self.corpus()?;
        let before = corpus.namesakes;
        let id = corpus.insert(line)?;
        // What a name stood for may have been the other event all along.
        if corpus.namesakes > before {
            self.numbering = new_numbering();
        }
        Ok(id)
    }

    /// Take in the event lines of content that was not read before. `None`
    /// stands for content that is not an event file at all.
    pub fn add_content(&mut self, key: &str, text: Option<&str>) -> Result<Vec<EntryId>> {
        let mut ids = Vec::new();
        let mut rejected = text.is_none();
        for line in text.unwrap_or_default().lines() {
            if line.trim().is_empty() {
                continue;
            }
            match self.insert(line)? {
                Some(id) => ids.push(id),
                None => rejected = true,
            }
        }
        if rejected {
            self.ledger.rejected.insert(key.to_owned());
            self.ledger.rejected_by = VERSION.to_owned();
        }
        self.contents_mut().0.insert(key.to_owned(), ids.clone());
        Ok(ids)
    }

    /// The event an immutable shard file must hold, judged by its name and
    /// size. `None`: read the file.
    pub fn shard(&mut self, hash: &[u8; 32], file_bytes: u64) -> Result<Option<EntryId>> {
        Ok(self.corpus()?.shard(hash, file_bytes))
    }

    /// The one event of this shard name. `None`: there is none, or more.
    pub fn only_shard(&mut self, hash: &[u8; 32]) -> Result<Option<EntryId>> {
        Ok(self.corpus()?.only_shard(hash))
    }

    pub fn set_source(&mut self, name: &str, revision: &str, place: SourcePlace, held: EntrySet) {
        let source = Source {
            revision: revision.to_owned(),
            place,
            held,
        };
        let before = self.ledger.sources.insert(name.to_owned(), source);
        self.note_moved(name, before);
    }

    /// Part of what a source holds: `held` joins what it was known to hold,
    /// and no revision is current, so the next pass goes on with it.
    pub fn set_unfinished_source(&mut self, name: &str, place: SourcePlace, mut held: EntrySet) {
        if let Some(before) = self.ledger.sources.get(name) {
            held.union(&before.held);
        }
        self.set_source(name, "", place, held);
    }

    /// The same events, found in another place.
    pub fn relocate_source(&mut self, name: &str, place: SourcePlace) {
        if let Some(source) = self.ledger.sources.get(name).cloned() {
            self.set_source(name, &source.revision, place, source.held);
        }
    }

    pub fn remove_source(&mut self, name: &str) {
        if let Some(before) = self.ledger.sources.remove(name) {
            self.note_moved(name, Some(before));
        }
    }

    fn note_moved(&mut self, name: &str, before: Option<Source>) {
        self.moved.entry(name.to_owned()).or_insert(before);
        self.changed = true;
    }

    /// The Works some moved source says something new about: an event no
    /// source held at the last pass, or a checkout that came or went.
    fn concerned_works(&mut self) -> Result<HashSet<String>> {
        let mut entries = EntrySet::default();
        let mut moved = Vec::new();
        for (name, before) in &self.moved {
            let after = self.ledger.sources.get(name);
            let same_place = matches!((before, after), (Some(before), Some(after)) if before.place == after.place);
            let empty = EntrySet::default();
            let held_before = before.as_ref().map_or(&empty, |source| &source.held);
            let held_after = after.map_or(&empty, |source| &source.held);
            if held_before == held_after && same_place {
                continue;
            }
            entries.union(&held_after.difference(held_before));
            moved.push(name.clone());
        }
        if moved.is_empty() {
            return Ok(HashSet::new());
        }
        self.corpus()?;
        let corpus = self.corpus.as_ref().expect("loaded above");
        // An event another source held already is folded; only where it
        // resolves can have changed.
        let folded = EntrySet::first(self.ledger.corpus.entries as EntryId);
        let mut works = entries
            .difference(&folded)
            .iter()
            .map(|id| corpus.entry(id).work)
            .collect::<HashSet<_>>();
        for name in moved {
            let before = self.moved[&name].as_ref();
            let after = self.ledger.sources.get(&name);
            if [before, after]
                .into_iter()
                .flatten()
                .all(|source| source.place.root.is_none())
            {
                continue;
            }
            let root = |source: Option<&'_ Source>, id: EntryId| {
                source
                    .filter(|source| source.held.contains(id))
                    .and_then(|source| fold::resolved_root(corpus.entry(id), &source.place))
                    .map(Path::to_path_buf)
            };
            let mut held = before.map(|source| source.held.clone()).unwrap_or_default();
            if let Some(after) = after {
                held.union(&after.held);
            }
            works.extend(
                held.iter()
                    .filter(|id| root(before, *id) != root(after, *id))
                    .map(|id| corpus.entry(id).work),
            );
        }
        Ok(works
            .into_iter()
            .map(|work| corpus.works.get(work).to_owned())
            .collect())
    }

    /// Fold what this pass changed into the Works and record it. Nothing is
    /// recorded before the Works are published, so a pass that stops anywhere
    /// is repeated with the same outcome.
    ///
    /// `fold_version` names the rules the Works were built with; another one
    /// folds every Work again from the corpus.
    pub fn publish(
        mut self,
        close_log: Option<&Path>,
        fold_version: &str,
    ) -> Result<WorkHistoryReport> {
        let mut report = WorkHistoryReport {
            sources: self.ledger.sources.len(),
            ..WorkHistoryReport::default()
        };
        if self.ledger.fold_version.as_deref() != Some(fold_version) || !self.works_path.exists() {
            report.rebuilt = true;
        }
        let concerned = self.concerned_works()?;
        let corpus_before = self.ledger.corpus.bytes;
        if let Some(corpus) = self.corpus.as_mut() {
            if corpus.len() != self.ledger.corpus.entries || self.ledger.corpus.sha256.is_empty() {
                self.ledger.corpus = corpus.persist()?;
                self.changed = true;
            }
        }
        report.bytes_written += (self.ledger.corpus.bytes - corpus_before) as u64;

        let left_roots = self
            .moved
            .values()
            .flatten()
            .filter_map(|before| before.place.root.clone())
            .collect::<HashSet<_>>();
        let mut retries = 0;
        loop {
            if let Some(path) = close_log {
                let covered = self.ledger.local_log.covered();
                self.ledger.local_log.refresh(path)?;
                self.changed |= covered != self.ledger.local_log.covered();
            }
            let unfolded = match close_log {
                Some(path) if !report.rebuilt => self.ledger.local_log.unfolded_rows(path)?,
                _ => Vec::new(),
            };
            if !report.rebuilt && concerned.is_empty() && unfolded.is_empty() {
                break;
            }
            let base = WorkItemsFoldBase::capture(&self.works_path)?;
            let empty;
            let previous = match base.projection() {
                Some(projection) => projection,
                None => {
                    empty = WorkItemsProjection::empty(UtcTimestamp::now());
                    &empty
                }
            };
            self.corpus()?;
            let corpus = self.corpus.as_ref().expect("loaded above");
            let mut works = concerned.clone();
            works.extend(unfolded.into_iter().map(|row| row.work_item_id));
            if report.rebuilt {
                works.extend(previous.work_items.iter().map(|item| item.id.clone()));
                works.extend(corpus.works.iter().map(str::to_owned));
                works.extend(self.ledger.local_log.works().map(str::to_owned));
            }
            let folded = fold::refold(
                previous,
                works,
                &fold::Inputs {
                    base: &base,
                    corpus,
                    sources: &self.ledger.sources,
                    log: &self.ledger.local_log,
                    log_path: close_log,
                    left_roots: &left_roots,
                },
            )?;
            let Some(folded) = folded else {
                break;
            };
            self.back_up_works()?;
            let log_end = self.ledger.local_log.file_len();
            let published = base.publish(&folded.projection, || {
                Ok(close_log.is_none_or(|path| {
                    fs::metadata(path).map_or(0, |metadata| metadata.len()) == log_end
                }))
            })?;
            if published {
                report.applied = folded.applied;
                report.refolded = folded.refolded;
                break;
            }
            retries += 1;
            if retries > PUBLICATION_RETRIES {
                return Err(GwtError::WorkEventsIntakeSnapshotChanged);
            }
        }
        if self.ledger.local_log.has_unfolded_rows() {
            self.ledger.local_log.mark_folded();
            self.changed = true;
        }
        if report.rebuilt {
            self.ledger.fold_version = Some(fold_version.to_owned());
            self.changed = true;
        }
        let ledger_path = self.dir.join(LEDGER_FILE);
        let contents_path = self.dir.join(CONTENTS_FILE);
        if self.contents_changed {
            let (digest, written) = self.contents().save(&contents_path)?;
            self.ledger.contents = digest;
            report.bytes_written += written;
        }
        if self.changed {
            report.bytes_written += self.ledger.save(&ledger_path)?;
        }
        report.bytes = self.ledger.corpus.bytes as u64
            + [&ledger_path, &contents_path]
                .map(|path| fs::metadata(path).map_or(0, |metadata| metadata.len()))
                .iter()
                .sum::<u64>();
        let published = (self.ledger.corpus.clone(), self.numbering);
        numberings().insert(self.dir.clone(), published);
        Ok(report)
    }

    /// FR-019: the Works as they were before this engine first wrote them.
    fn back_up_works(&self) -> Result<()> {
        let backup = self.dir.join(BACKUP_DIR);
        if backup.exists() {
            return Ok(());
        }
        let staged = self.dir.join(format!("{BACKUP_DIR}.partial"));
        fs::create_dir_all(&staged)?;
        for path in WorkItemsFoldBase::files(&self.works_path) {
            let Some(name) = path.file_name().filter(|_| path.exists()) else {
                continue;
            };
            fs::copy(&path, staged.join(name))?;
        }
        fs::rename(&staged, &backup)?;
        Ok(())
    }
}
