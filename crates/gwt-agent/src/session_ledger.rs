//! Session ledger cache — mtime/size-keyed incremental loader for
//! `~/.gwt/sessions/*.toml`.
//!
//! The Workspace projection attaches the machine-local session ledger to
//! every branch row (SPEC-2359 FR-402). Ledgers grow into the thousands of
//! TOML files, and re-parsing all of them on every projection broadcast made
//! window close (and every other projection-bearing action) stall for
//! ~1 second per event ("the × button does not close the window", user
//! report 2026-06-11). This cache re-parses only files whose (mtime, size)
//! changed and drops entries whose files disappeared, turning the steady
//! state into a readdir + stat sweep. While the directory itself is unchanged,
//! even that sweep is skipped, and while seats keep replacing their own
//! records, only recent records are stat'ed (Issue #8121).

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// What a stat says about a ledger file. Unequal stamps mean another file or
/// other contents.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileStamp {
    pub(crate) mtime: SystemTime,
    pub(crate) size: u64,
    /// The file behind the name, on platforms whose listing names it too.
    pub(crate) inode: Option<u64>,
}

struct CachedSession {
    stamp: FileStamp,
    session: Option<Arc<crate::Session>>,
    /// The newest shared sweep that listed this file.
    listed_by: AtomicU64,
}

impl FileStamp {
    /// Of one record, or `None` when it is no record or cannot be looked at.
    pub(crate) fn of(path: &Path) -> Option<Self> {
        candidate_metadata(None, path)
    }

    /// Nobody replaced this record for a while.
    pub(crate) fn is_settled(&self, now: SystemTime) -> bool {
        now.duration_since(self.mtime)
            .is_ok_and(|age| age >= SETTLED_FILE_AGE)
    }
}

impl CachedSession {
    fn listed_in(self: &Arc<Self>, sweep: u64) -> Arc<Self> {
        self.listed_by.fetch_max(sweep, Ordering::Relaxed);
        Arc::clone(self)
    }

    /// Whether the listing alone shows that this file is still the one that was
    /// read. Every Session writer renames a new file into place, so a record
    /// that was replaced is listed with another inode. A recent record is
    /// always stat'ed: it is likely to change again, and its next file can get
    /// the inode of an earlier one.
    fn is_same_listed_file(&self, inode: Option<u64>, now: SystemTime) -> bool {
        inode.is_some() && self.stamp.inode == inode && self.stamp.is_settled(now)
    }
}

#[derive(Default)]
pub struct SessionLedgerCache {
    /// Keyed by file name: a ledger is one directory, and comparing whole paths
    /// was a fifth of a sweep over thousands of records.
    entries: HashMap<OsString, Arc<CachedSession>>,
    /// What the last shared sweep listed, in the order of the listing. A
    /// filesystem lists the names it already listed in the same order, so the
    /// next sweep walks both together instead of looking up every name.
    listing: Vec<(OsString, Arc<CachedSession>)>,
    /// The sweep that listed it.
    listing_sweep: u64,
    settled: Option<SettledDirectory>,
    /// When a sweep last began that stat'ed every file.
    stated_every_file_at: Option<Instant>,
    /// Shared sweeps begun so far.
    sweeps: u64,
    /// Entries added, replaced or removed so far. A sweep settles the directory
    /// only if every change since it began was its own.
    changes: u64,
    /// Number of Session parse attempts, including malformed/missing-field
    /// failures. Valid non-Session TOML type checks are not counted.
    pub parse_count: u64,
}

/// A complete sweep of a directory that had stopped changing before it began.
/// Every Session writer renames a finished file into place, which updates the
/// directory's modification time, so an unchanged time means unchanged files.
#[derive(Clone, Copy)]
struct SettledDirectory {
    modified: SystemTime,
    swept_at: Instant,
}

/// Longer than one tick of any supported filesystem clock. A change in the
/// same tick as `modified` would otherwise be invisible.
const DIRECTORY_SETTLE: Duration = Duration::from_secs(2);
/// Stat every file again after this long, for an editor that writes in place.
/// Only a record that nobody replaced for [`SETTLED_FILE_AGE`] waits for it, and
/// gwt itself replaces its records. The host and every project's gwtd each keep
/// a ledger of tens of thousands of records, so a shorter time costs more than
/// all other sweeps: at five minutes it was most of what a gwtd used whose
/// project had nothing to do (Issue #8121).
const FULL_SWEEP_INTERVAL: Duration = Duration::from_secs(30 * 60);
/// A record left alone for this long belongs to a finished seat or an idle one.
const SETTLED_FILE_AGE: Duration = Duration::from_secs(10 * 60);

/// The directory's modification time, where the platform updates it at once.
fn directory_modified(sessions_dir: &Path) -> Option<SystemTime> {
    cfg!(unix)
        .then(|| std::fs::metadata(sessions_dir).ok()?.modified().ok())
        .flatten()
}

type SharedLedger = Arc<Mutex<SessionLedgerCache>>;

static CACHES: OnceLock<Mutex<HashMap<PathBuf, SharedLedger>>> = OnceLock::new();

#[cfg(test)]
thread_local! {
    static DIRECTORY_CACHE_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
thread_local! {
    static CANDIDATE_PATH_METADATA_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl SessionLedgerCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Load every session under `sessions_dir`, reusing parsed entries whose
    /// (mtime, size) are unchanged. Files that fail to stat or parse are
    /// skipped, matching the previous eager loader's semantics.
    pub fn load(&mut self, sessions_dir: &Path) -> Vec<crate::Session> {
        self.try_load(sessions_dir)
            .unwrap_or_default()
            .into_iter()
            .map(Arc::unwrap_or_clone)
            .collect()
    }

    fn try_load(&mut self, sessions_dir: &Path) -> std::io::Result<Vec<Arc<crate::Session>>> {
        let dir = std::fs::read_dir(sessions_dir).inspect_err(|_| self.entries.clear())?;
        let mut seen = HashSet::new();
        let mut sessions = Vec::new();
        for entry in dir.flatten() {
            let path = entry.path();
            let Some(stamp) = candidate_metadata(Some(&entry), &path) else {
                continue;
            };
            if let Some(session) = self.load_entry(&path, stamp, false) {
                sessions.push(session);
            }
            seen.insert(entry.file_name());
        }
        self.retain_seen(&seen);
        Ok(sessions)
    }

    /// Whatever was not re-seen by a sweep no longer exists on disk.
    fn retain_seen(&mut self, seen: &HashSet<OsString>) {
        let before = self.entries.len();
        self.entries.retain(|name, _| seen.contains(name));
        self.changes += (before - self.entries.len()) as u64;
    }

    fn load_entry(
        &mut self,
        path: &Path,
        stamp: FileStamp,
        fresh_success: bool,
    ) -> Option<Arc<crate::Session>> {
        if let Some(hit) = self.entries.get(path.file_name()?) {
            if hit.stamp == stamp && (!fresh_success || hit.session.is_none()) {
                return hit.session.clone();
            }
        }
        self.commit_entry(
            path,
            stamp,
            Self::parse_entry(path, fresh_success),
            fresh_success,
        )
    }

    /// The cached answer for a file that `sweep` listed, if it is unchanged.
    fn listed_entry(
        &self,
        name: &OsStr,
        sweep: u64,
        unchanged: impl FnOnce(&CachedSession) -> bool,
    ) -> Option<Arc<CachedSession>> {
        self.entries
            .get(name)
            .filter(|hit| unchanged(hit))
            .map(|hit| hit.listed_in(sweep))
    }

    /// The cached answers that the listing alone vouches for.
    fn listed_entries(
        &self,
        listed: &[(OsString, std::fs::DirEntry)],
        sweep: u64,
        now: SystemTime,
    ) -> Vec<Option<Arc<CachedSession>>> {
        let mut next = 0;
        listed
            .iter()
            .map(|(name, entry)| {
                let inode = listed_inode(entry);
                // One step ahead: the file that was listed here may be gone.
                let ahead = self.listing[next..]
                    .iter()
                    .take(2)
                    .position(|(known, _)| known == name);
                let Some(ahead) = ahead else {
                    return self
                        .listed_entry(name, sweep, |hit| hit.is_same_listed_file(inode, now));
                };
                next += ahead + 1;
                let (_, hit) = &self.listing[next - 1];
                hit.is_same_listed_file(inode, now)
                    .then(|| hit.listed_in(sweep))
            })
            .collect()
    }

    /// Forget what neither `sweep` nor a later one listed.
    fn retain_listed(&mut self, sweep: u64) {
        let before = self.entries.len();
        self.entries
            .retain(|_, entry| entry.listed_by.load(Ordering::Relaxed) >= sweep);
        self.changes += (before - self.entries.len()) as u64;
    }

    fn is_cached_failure(&self, path: &Path, stamp: FileStamp) -> bool {
        path.file_name()
            .and_then(|name| self.entries.get(name))
            .is_some_and(|hit| hit.stamp == stamp && hit.session.is_none())
    }

    fn commit_entry(
        &mut self,
        path: &Path,
        stamp: FileStamp,
        parsed: (
            Result<Option<crate::Session>, String>,
            Option<crate::Session>,
            u64,
        ),
        fresh_success: bool,
    ) -> Option<Arc<crate::Session>> {
        let (result, candidate, attempts) = parsed;
        self.parse_count += attempts;
        let session = match result {
            Ok(session) => session.map(Arc::new),
            Err(error) => {
                // Concurrent candidate misses may parse twice, but only the
                // first matching failure commit emits the diagnostic.
                if !self.is_cached_failure(path, stamp) {
                    tracing::warn!(path = %path.display(), %error, "Cannot load session; leaving it unchanged");
                }
                None
            }
        };
        let result = if fresh_success {
            candidate.map(Arc::new)
        } else {
            session.clone()
        };
        let name = path.file_name()?;
        let known = self.entries.get(name);
        // Another reader read the same file meanwhile. The last listing holds
        // that very entry and marks it for the next sweeps, so a second one in
        // its place would be dropped as a file that is gone (Issue #8121).
        if known.is_some_and(|known| {
            known.stamp == stamp && known.session.is_some() == session.is_some()
        }) {
            return result;
        }
        let listed_by = known.map_or(0, |entry| entry.listed_by.load(Ordering::Relaxed));
        self.settled = None;
        self.changes += 1;
        self.entries.insert(
            name.to_owned(),
            Arc::new(CachedSession {
                stamp,
                session,
                listed_by: AtomicU64::new(listed_by),
            }),
        );
        result
    }

    fn parse_entry(
        path: &Path,
        fresh_success: bool,
    ) -> (
        Result<Option<crate::Session>, String>,
        Option<crate::Session>,
        u64,
    ) {
        let Ok(content) = std::fs::read_to_string(path) else {
            return (Ok(None), None, 0);
        };
        let parsed = toml::from_str::<toml::Value>(&content);
        // Legacy display/launch preferences have no Session identity. Keep
        // them in place, but never deserialize or warn about them as Sessions.
        if parsed.as_ref().is_ok_and(lacks_session_identity) {
            return (Ok(None), None, 0);
        }
        let mut result = parsed
            .and_then(crate::Session::from_toml_value)
            .map_err(|error| error.to_string())
            .and_then(|session| {
                if path.file_stem().and_then(|stem| stem.to_str()) != Some(session.id.as_str()) {
                    Err("session id does not match filename".to_string())
                } else {
                    Ok(Some(session))
                }
            });
        // Keep startup's verbatim schema for its authoritative update barrier;
        // normalize only the cache copy, before acquiring the shared guard.
        let candidate = if fresh_success {
            result.as_ref().ok().cloned().flatten()
        } else {
            None
        };
        if let Ok(Some(session)) = &mut result {
            session.migrate_legacy_launch_args();
        }
        (result, candidate, 1)
    }
}

fn candidate_path_metadata(path: &Path) -> std::io::Result<std::fs::Metadata> {
    #[cfg(test)]
    CANDIDATE_PATH_METADATA_READS.with(|count| count.set(count.get().wrapping_add(1)));
    std::fs::symlink_metadata(path)
}

fn is_candidate_path(path: &Path) -> bool {
    path.file_name().is_some_and(is_candidate_name)
}

/// A visible `*.toml`. Hidden files are writes in progress.
fn is_candidate_name(name: &OsStr) -> bool {
    let name = name.as_encoded_bytes();
    name.ends_with(b".toml") && !name.starts_with(b".")
}

/// A hidden file in the Session directory is a write in progress, not a Session.
pub fn is_temporary_path(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with('.'))
}

fn lacks_session_identity(value: &toml::Value) -> bool {
    value.get("id").is_none()
}

/// Whether this file provably holds settings rather than a Session record.
/// An empty file, or one that still names a worktree, may be a damaged Session,
/// so a caller that must account for every Session keeps refusing it.
pub fn is_settings_file(path: &Path) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|content| toml::from_str::<toml::Value>(&content).ok())
        .is_some_and(|value| {
            lacks_session_identity(&value)
                && value.get("worktree_path").is_none()
                && value.as_table().is_some_and(|table| !table.is_empty())
        })
}

fn candidate_metadata(entry: Option<&std::fs::DirEntry>, path: &Path) -> Option<FileStamp> {
    if !is_candidate_path(path) {
        return None;
    }
    #[cfg(windows)]
    let metadata = if let Some(entry) = entry {
        use std::os::windows::fs::MetadataExt;
        let metadata = entry.metadata().ok()?;
        if metadata.file_attributes() & 0x400 != 0 {
            // Reparse points retain the original no-follow path semantics.
            candidate_path_metadata(path).ok()?
        } else {
            metadata
        }
    } else {
        candidate_path_metadata(path).ok()?
    };
    #[cfg(not(windows))]
    let metadata = {
        let _ = entry;
        candidate_path_metadata(path).ok()?
    };
    if !metadata.is_file() {
        return None;
    }
    #[cfg(unix)]
    let inode = Some(std::os::unix::fs::MetadataExt::ino(&metadata));
    #[cfg(not(unix))]
    let inode = None;
    Some(FileStamp {
        mtime: metadata.modified().ok()?,
        size: metadata.len(),
        inode,
    })
}

/// The inode that the listing itself names, without another system call.
fn listed_inode(entry: &std::fs::DirEntry) -> Option<u64> {
    #[cfg(unix)]
    return Some(std::os::unix::fs::DirEntryExt::ino(entry));
    #[cfg(not(unix))]
    {
        let _ = entry;
        None
    }
}

/// Read only a metadata-selected startup candidate. Unchanged non-Sessions
/// and failures reuse the shared cache; successful Sessions are read fresh,
/// without migration, before the caller's authoritative writer barrier.
pub fn load_session_candidate(sessions_dir: &Path, session_id: &str) -> Option<crate::Session> {
    crate::validate_session_id_path_component(session_id).ok()?;
    let path = sessions_dir.join(format!("{session_id}.toml"));
    let stamp = candidate_metadata(None, &path)?;
    let (ledger, _, _) = directory_cache(sessions_dir);
    if with_ledger(&ledger, |cache| cache.is_cached_failure(&path, stamp)).0 {
        return None;
    }
    // Preserve startup's bounded parallel parsing: the fresh read is outside
    // the shared guard; only the negative check and result commit are locked.
    let parsed = SessionLedgerCache::parse_entry(&path, true);
    with_ledger(&ledger, |cache| {
        cache.commit_entry(&path, stamp, parsed, true)
    })
    .0
    .map(Arc::unwrap_or_clone)
}

// Resolve once per sweep. Never hold the directory registry while locking
// a ledger, or either lock while reading files and parsing Sessions.
fn directory_cache(sessions_dir: &Path) -> (SharedLedger, Duration, Duration) {
    let started = Instant::now();
    #[cfg(test)]
    DIRECTORY_CACHE_LOOKUPS.with(|count| count.set(count.get() + 1));
    let mut caches = CACHES
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let locked = Instant::now();
    let ledger = caches
        .entry(sessions_dir.to_path_buf())
        .or_default()
        .clone();
    (ledger, locked.elapsed(), locked.duration_since(started))
}

#[cfg(test)]
fn with_shared_cache<T>(
    sessions_dir: &Path,
    load: impl FnOnce(&mut SessionLedgerCache) -> T,
) -> (T, Duration, Duration, u64) {
    with_ledger(&directory_cache(sessions_dir).0, load)
}

fn with_ledger<T>(
    ledger: &SharedLedger,
    load: impl FnOnce(&mut SessionLedgerCache) -> T,
) -> (T, Duration, Duration, u64) {
    let started = Instant::now();
    let mut cache = ledger
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let locked = Instant::now();
    let previous_parse_count = cache.parse_count;
    let result = load(&mut cache);
    let parse_attempts = cache.parse_count - previous_parse_count;
    (
        result,
        locked.elapsed(),
        locked.duration_since(started),
        parse_attempts,
    )
}

/// Share both successful and failed directory reads across read-only ledger
/// consumers. Exact authority reads still use `Session::load` under its lease.
pub fn load_sessions(sessions_dir: &Path) -> std::io::Result<Vec<crate::Session>> {
    load_sessions_shared(sessions_dir)
        .map(|sessions| sessions.into_iter().map(Arc::unwrap_or_clone).collect())
}

/// A single consumer pair separated by other work (e.g. usage account I/O).
/// Never keep the cache lock across that work or reuse a partial directory read.
pub struct SessionLedgerRead {
    directory: PathBuf,
    sessions: Vec<Arc<crate::Session>>,
    watch: Option<DirectoryWatch>,
    /// The records that somebody replaced lately. The sweep itself vouched for
    /// the others, which are nearly all of them.
    recent: Vec<(OsString, FileStamp)>,
}

// Directory timestamps alone can miss additions on the same clock tick.
// Register before read_dir. Keep the descriptor open until the second
// consumer and use a nonblocking check, with no background thread.
#[cfg(target_os = "macos")]
struct DirectoryWatch {
    directory: std::fs::File,
    queue: nix::sys::event::Kqueue,
    event: nix::sys::event::KEvent,
}

#[cfg(target_os = "macos")]
impl DirectoryWatch {
    fn start(path: &Path) -> Option<Self> {
        use nix::sys::event::{EvFlags, EventFilter, FilterFlag, KEvent, Kqueue};
        use std::os::fd::AsRawFd;
        let directory = std::fs::File::open(path).ok()?;
        let queue = Kqueue::new().ok()?;
        let event = KEvent::new(
            directory.as_raw_fd() as usize,
            EventFilter::EVFILT_VNODE,
            EvFlags::EV_ADD,
            FilterFlag::NOTE_WRITE
                | FilterFlag::NOTE_DELETE
                | FilterFlag::NOTE_RENAME
                | FilterFlag::NOTE_REVOKE
                | FilterFlag::NOTE_LINK
                | FilterFlag::NOTE_ATTRIB,
            0,
            0,
        );
        queue.kevent(&[event], &mut [], None).ok()?;
        Some(Self {
            directory,
            queue,
            event,
        })
    }

    fn unchanged(&self, path: &Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        let (Ok(original), Ok(current)) = (self.directory.metadata(), std::fs::metadata(path))
        else {
            return false;
        };
        let mut events = [self.event];
        original.dev() == current.dev()
            && original.ino() == current.ino()
            && matches!(
                self.queue.kevent(
                    &[],
                    &mut events,
                    Some(libc::timespec {
                        tv_sec: 0,
                        tv_nsec: 0
                    })
                ),
                Ok(0)
            )
    }
}

#[cfg(not(target_os = "macos"))]
struct DirectoryWatch;

#[cfg(not(target_os = "macos"))]
impl DirectoryWatch {
    fn start(_: &Path) -> Option<Self> {
        None
    }
    fn unchanged(&self, _: &Path) -> bool {
        false
    }
}

impl SessionLedgerRead {
    pub fn load(directory: &Path) -> std::io::Result<Self> {
        let mut watch = DirectoryWatch::start(directory);
        let mut recent = Vec::new();
        let now = SystemTime::now();
        let sessions = sweep_shared(directory, true, |entry| {
            if let Some((name, stamp)) = entry {
                if watch.is_some() && !stamp.is_settled(now) {
                    recent.push((name.to_owned(), stamp));
                }
            } else {
                watch = None;
            }
        })?;
        Ok(Self {
            directory: directory.to_owned(),
            sessions,
            watch,
            recent,
        })
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn sessions(&self) -> &[Arc<crate::Session>] {
        &self.sessions
    }

    pub fn into_current(self) -> std::io::Result<Vec<Arc<crate::Session>>> {
        // Directory changes cover membership, not in-place writes. Match
        // the regular loader's no-follow, mtime and size contract as well.
        if self
            .watch
            .as_ref()
            .is_some_and(|watch| watch.unchanged(&self.directory))
            && self.recent.iter().all(|(name, stamp)| {
                candidate_metadata(None, &self.directory.join(name)) == Some(*stamp)
            })
            && self
                .watch
                .as_ref()
                .is_some_and(|watch| watch.unchanged(&self.directory))
        {
            return Ok(self.sessions);
        }
        // An in-place write leaves the directory time as it was, so a settled
        // directory would answer with the rows that were just refused.
        sweep_shared(&self.directory, false, |_| {})
    }
}

/// Load immutable snapshots without cloning unchanged Session contents.
/// Replacing a cache entry leaves earlier snapshots valid for their readers.
pub fn load_sessions_shared(sessions_dir: &Path) -> std::io::Result<Vec<Arc<crate::Session>>> {
    sweep_shared(sessions_dir, true, |_| {})
}

fn sweep_shared(
    sessions_dir: &Path,
    reuse_settled: bool,
    mut observe: impl FnMut(Option<(&OsStr, FileStamp)>),
) -> std::io::Result<Vec<Arc<crate::Session>>> {
    let started = Instant::now();
    let (ledger, mut hold, mut wait) = directory_cache(sessions_dir);
    // Read before the listing: a change during the sweep leaves a newer time.
    let modified = directory_modified(sessions_dir);
    if let Some(modified) = modified.filter(|_| reuse_settled) {
        let reused = with_ledger(&ledger, |cache| {
            let settled = cache.settled?;
            if settled.modified != modified || settled.swept_at.elapsed() >= FULL_SWEEP_INTERVAL {
                return None;
            }
            Some(
                cache
                    .entries
                    .iter()
                    .filter_map(|(name, entry)| {
                        observe(Some((name, entry.stamp)));
                        entry.session.clone()
                    })
                    .collect(),
            )
        })
        .0;
        if let Some(sessions) = reused {
            return Ok(sessions);
        }
    }
    let settles = modified.is_some_and(|modified| {
        SystemTime::now()
            .duration_since(modified)
            .is_ok_and(|age| age >= DIRECTORY_SETTLE)
    });
    // Stat every file in the first sweep and then once per interval. Between
    // those, the listing itself vouches for a record that nobody touched
    // lately, however often the records of working seats are replaced.
    let ((changes_before, sweep, stat_all), held, waited, _) = with_ledger(&ledger, |cache| {
        cache.sweeps += 1;
        let stat_all = cache
            .stated_every_file_at
            .is_none_or(|at| at.elapsed() >= FULL_SWEEP_INTERVAL);
        (cache.changes, cache.sweeps, stat_all)
    });
    hold += held;
    wait += waited;
    let mut own_changes = 0;
    let mut complete = true;
    let mut parse_attempts = 0;
    let mut listing = Vec::new();
    let result = std::fs::read_dir(sessions_dir).map(|dir| {
        let mut listed = Vec::new();
        for entry in dir {
            let Ok(entry) = entry else {
                complete = false;
                observe(None);
                continue;
            };
            let name = entry.file_name();
            if is_candidate_name(&name) {
                listed.push((name, entry));
            }
        }
        // One lock for the whole listing: with thousands of records, taking it
        // for each of them cost as much as the comparison.
        let now = SystemTime::now();
        let (mut known, held, waited, _) = with_ledger(&ledger, |cache| {
            if stat_all {
                vec![None; listed.len()]
            } else {
                cache.listed_entries(&listed, sweep, now)
            }
        });
        hold += held;
        wait += waited;
        // Stat the rest without the lock, then compare all of them at once.
        let stamps = listed
            .iter()
            .zip(&known)
            .map(|((_, entry), known)| match known {
                Some(known) => Some(known.stamp),
                None => candidate_metadata(Some(entry), &entry.path()),
            })
            .collect::<Vec<_>>();
        let (_, held, waited, _) = with_ledger(&ledger, |cache| {
            for (((name, _), stamp), known) in listed.iter().zip(&stamps).zip(&mut known) {
                if let (Some(stamp), None) = (stamp, &known) {
                    *known = cache.listed_entry(name, sweep, |hit| hit.stamp == *stamp);
                }
            }
        });
        hold += held;
        wait += waited;
        let mut sessions = Vec::with_capacity(listed.len());
        listing.reserve(listed.len());
        for (((name, entry), stamp), known) in listed.into_iter().zip(stamps).zip(known) {
            let Some(stamp) = stamp else {
                complete = false;
                observe(None);
                continue;
            };
            observe(Some((&name, stamp)));
            let known = if known.is_some() {
                known
            } else {
                let path = entry.path();
                // Two first sweeps often overlap. What the other one has read
                // by now need not be read again.
                let (read_meanwhile, held, waited, _) = with_ledger(&ledger, |cache| {
                    cache.listed_entry(&name, sweep, |hit| hit.stamp == stamp)
                });
                hold += held;
                wait += waited;
                read_meanwhile.or_else(|| {
                    let parsed = SessionLedgerCache::parse_entry(&path, false);
                    let ((committed, changes), held, waited, attempts) =
                        with_ledger(&ledger, |cache| {
                            let before = cache.changes;
                            cache.commit_entry(&path, stamp, parsed, false);
                            let committed = cache.listed_entry(&name, sweep, |_| true);
                            (committed, cache.changes - before)
                        });
                    hold += held;
                    wait += waited;
                    parse_attempts += attempts;
                    own_changes += changes;
                    committed
                })
            };
            if let Some(known) = known {
                sessions.extend(known.session.clone());
                listing.push((name, known));
            }
        }
        sessions
    });
    let (_, held, waited, _) = with_ledger(&ledger, |cache| {
        // A sweep that overlapped this one may have put back an older entry or
        // dropped one that it listed too early to see.
        let alone = cache.changes == changes_before + own_changes;
        cache.retain_listed(sweep);
        if sweep > cache.listing_sweep && result.is_ok() {
            cache.listing_sweep = sweep;
            std::mem::swap(&mut cache.listing, &mut listing);
        }
        if stat_all && result.is_ok() {
            cache.stated_every_file_at = Some(started);
        }
        // Reusing the directory is as good as the last look at each file.
        let swept_at = cache.stated_every_file_at;
        cache.settled = modified
            .filter(|_| settles && complete && alone && result.is_ok())
            .zip(swept_at)
            .map(|(modified, swept_at)| SettledDirectory { modified, swept_at });
    });
    hold += held;
    wait += waited;
    tracing::debug!(
        session_sweep_us = started.elapsed().as_micros() as u64,
        session_scan_us = hold.as_micros() as u64,
        cache_lock_wait_us = wait.as_micros() as u64,
        parse_attempts,
        "Session ledger sweep measured"
    );
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn write_session(dir: &Path, branch: &str) -> crate::Session {
        let session = crate::Session::new(Path::new("/tmp/repo"), branch, crate::AgentId::Codex);
        session.save(dir).expect("save session");
        session
    }

    #[cfg(unix)]
    fn age_directory(dir: &Path, seconds: u64) {
        std::fs::File::open(dir)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(seconds))
            .unwrap();
    }

    /// Issue #8121: a settled directory is one stat, not one stat per file.
    #[cfg(unix)]
    #[test]
    fn a_settled_directory_is_not_swept_again_until_it_changes() {
        let tmp = tempdir().unwrap();
        let mut kept = write_session(tmp.path(), "kept");
        let removed = write_session(tmp.path(), "removed");
        let path = tmp.path().join(format!("{}.toml", kept.id));
        let settled = || with_shared_cache(tmp.path(), |cache| cache.settled.is_some()).0;

        // A directory that changed a moment ago can change again unnoticed.
        assert_eq!(load_sessions_shared(tmp.path()).unwrap().len(), 2);
        assert!(!settled());

        age_directory(tmp.path(), 10);
        assert_eq!(load_sessions_shared(tmp.path()).unwrap().len(), 2);
        assert!(settled());

        // Writing in place does not touch the directory, so this proves that
        // the files were not looked at.
        let before = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, "not a session").unwrap();
        let read = SessionLedgerRead::load(tmp.path()).unwrap();
        assert_eq!(read.sessions().len(), 2);
        // A reader that checks its rows against the files gets the real ones.
        assert_eq!(read.into_current().unwrap().len(), 1);
        std::fs::write(&path, before).unwrap();

        // A normal save and a removal both change the directory.
        kept.model = Some("changed".into());
        kept.save(tmp.path()).unwrap();
        std::fs::remove_file(tmp.path().join(format!("{}.toml", removed.id))).unwrap();
        let current = load_sessions_shared(tmp.path()).unwrap();
        assert_eq!(current.len(), 1);
        assert_eq!(current[0].model.as_deref(), Some("changed"));
        assert!(!settled());
    }

    /// Issue #8121: while seats work, their records are replaced all the time
    /// and the directory never settles. The listing vouches for old records.
    #[cfg(unix)]
    #[test]
    fn a_changing_directory_stats_only_recent_records() {
        let tmp = tempdir().unwrap();
        let old = |seconds: u64| SystemTime::now() - Duration::from_secs(seconds);
        let file = |session: &crate::Session| tmp.path().join(format!("{}.toml", session.id));
        let age = |session: &crate::Session| {
            let record = std::fs::File::open(file(session)).unwrap();
            record.set_modified(old(3_600)).unwrap();
        };
        let mut finished = (0..5)
            .map(|index| write_session(tmp.path(), &format!("finished-{index}")))
            .collect::<Vec<_>>();
        finished.iter().for_each(age);
        let mut working = write_session(tmp.path(), "working");
        let load = |working: &mut crate::Session| {
            working.model = Some(format!("{}x", working.model.clone().unwrap_or_default()));
            working.save(tmp.path()).unwrap();
            let before = CANDIDATE_PATH_METADATA_READS.with(std::cell::Cell::get);
            let rows = load_sessions_shared(tmp.path()).unwrap();
            let stats = CANDIDATE_PATH_METADATA_READS.with(std::cell::Cell::get) - before;
            assert!(rows.iter().any(|row| row.model == working.model));
            (rows, stats)
        };
        assert_eq!(load(&mut working).1, 6, "the first sweep knows nothing");
        assert_eq!(load(&mut working).1, 1, "only the working seat's record");

        // A replaced old record is another file, whatever its time says.
        finished[0].model = Some("resumed".into());
        finished[0].save(tmp.path()).unwrap();
        age(&finished[0]);
        let (rows, stats) = load(&mut working);
        assert_eq!(stats, 2);
        assert!(rows
            .iter()
            .any(|row| row.model.as_deref() == Some("resumed")));

        // Added and removed records are found through the listing.
        std::fs::remove_file(file(&finished[1])).unwrap();
        write_session(tmp.path(), "added");
        assert_eq!(load(&mut working).0.len(), 6);

        // An editor that writes in place is found when the time is up.
        let mut edited = finished[2].clone();
        edited.model = Some("edited-in-place".into());
        std::fs::write(file(&edited), toml::to_string(&edited).unwrap()).unwrap();
        with_shared_cache(tmp.path(), |cache| {
            let at = cache.stated_every_file_at.as_mut().unwrap();
            *at = at.checked_sub(FULL_SWEEP_INTERVAL).unwrap();
        });
        let (rows, stats) = load(&mut working);
        assert_eq!(stats, 6);
        assert!(rows
            .iter()
            .any(|row| row.model.as_deref() == Some("edited-in-place")));
    }

    /// An older sweep that listed the directory before a Session existed can
    /// finish during a newer one. Settling then would hide that Session.
    #[cfg(unix)]
    /// The next sweep walks the last listing along with the directory, so names
    /// that came, went or were replaced must not shift the answers.
    #[test]
    fn a_listing_that_changed_answers_every_record_with_its_own_session() {
        let tmp = tempdir().unwrap();
        let old = SystemTime::now() - SETTLED_FILE_AGE * 2;
        let age = |session: &crate::Session| {
            std::fs::File::open(tmp.path().join(format!("{}.toml", session.id)))
                .unwrap()
                .set_modified(old)
                .unwrap();
        };
        let mut expected = std::collections::BTreeMap::new();
        for number in 0..40 {
            let session = write_session(tmp.path(), &format!("start-{number}"));
            age(&session);
            expected.insert(session.id.clone(), session.branch.clone());
        }
        let load = || {
            load_sessions_shared(tmp.path())
                .unwrap()
                .iter()
                .map(|session| (session.id.clone(), session.branch.clone()))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        assert_eq!(load(), expected);

        for round in 0..6 {
            let ids = expected.keys().cloned().collect::<Vec<_>>();
            for id in ids.iter().skip(round).step_by(5).take(round) {
                std::fs::remove_file(tmp.path().join(format!("{id}.toml"))).unwrap();
                expected.remove(id);
            }
            for number in 0..round {
                let session = write_session(tmp.path(), &format!("round-{round}-{number}"));
                age(&session);
                expected.insert(session.id.clone(), session.branch.clone());
            }
            let replaced = ids[ids.len() - 1 - round].clone();
            if expected.contains_key(&replaced) {
                let path = tmp.path().join(format!("{replaced}.toml"));
                let mut session = crate::Session::load(&path).unwrap();
                session.branch = format!("replaced-{round}");
                session.save(tmp.path()).unwrap();
                expected.insert(replaced, session.branch);
            }
            let before = CANDIDATE_PATH_METADATA_READS.with(std::cell::Cell::get);
            assert_eq!(load(), expected, "round {round}");
            let stats = CANDIDATE_PATH_METADATA_READS.with(std::cell::Cell::get) - before;
            // Only what is new or recent, never the settled records.
            #[cfg(unix)]
            assert!(stats <= 2 * round + 2, "round {round} stat'ed {stats}");
            #[cfg(not(unix))]
            let _ = stats;
        }
    }

    /// Issue #8121: gwt starts with several readers of the ledger at once. Each
    /// read every record, and the one that finished last put its own entries in
    /// place of those that the next sweeps mark. Those were then dropped: a
    /// settled directory answered without them, and the next full sweep read
    /// tens of thousands of records again.
    #[cfg(unix)]
    #[test]
    fn overlapping_first_sweeps_keep_one_entry_for_each_record() {
        let tmp = tempdir().unwrap();
        for number in 0..4 {
            let session = write_session(tmp.path(), &format!("work/{number}"));
            std::fs::File::open(tmp.path().join(format!("{}.toml", session.id)))
                .unwrap()
                .set_modified(SystemTime::now() - SETTLED_FILE_AGE * 2)
                .unwrap();
        }
        let state =
            || with_shared_cache(tmp.path(), |cache| (cache.parse_count, cache.entries.len())).0;
        let mut overlapped = false;
        let first = sweep_shared(tmp.path(), true, |_| {
            if !std::mem::replace(&mut overlapped, true) {
                assert_eq!(load_sessions_shared(tmp.path()).unwrap().len(), 4);
            }
        });
        assert_eq!(first.unwrap().len(), 4);
        assert_eq!(state(), (4, 4), "each record is read once");

        // The listing vouches for the records of this sweep.
        age_directory(tmp.path(), 10);
        assert_eq!(load_sessions_shared(tmp.path()).unwrap().len(), 4);
        // The settled directory answers this one from the entries.
        assert_eq!(load_sessions_shared(tmp.path()).unwrap().len(), 4);
        assert_eq!(state(), (4, 4));
    }

    /// Startup reads one record afresh, whatever the shared entry says.
    #[cfg(unix)]
    #[test]
    fn a_fresh_read_of_a_known_record_leaves_its_entry_in_place() {
        let tmp = tempdir().unwrap();
        let session = write_session(tmp.path(), "work/known");
        std::fs::File::open(tmp.path().join(format!("{}.toml", session.id)))
            .unwrap()
            .set_modified(SystemTime::now() - SETTLED_FILE_AGE * 2)
            .unwrap();
        assert_eq!(load_sessions_shared(tmp.path()).unwrap().len(), 1);
        assert!(load_session_candidate(tmp.path(), &session.id).is_some());
        age_directory(tmp.path(), 10);
        for _ in 0..3 {
            assert_eq!(load_sessions_shared(tmp.path()).unwrap().len(), 1);
        }
    }

    #[test]
    fn a_sweep_overlapped_by_an_older_one_does_not_settle_the_directory() {
        let tmp = tempdir().unwrap();
        write_session(tmp.path(), "first");
        write_session(tmp.path(), "second");
        #[cfg(unix)]
        age_directory(tmp.path(), 10);
        let mut listed = 0;
        let rows = sweep_shared(tmp.path(), true, |_| {
            listed += 1;
            if listed == 2 {
                // The older sweep saw neither Session.
                with_shared_cache(tmp.path(), |cache| cache.retain_listed(u64::MAX));
            }
        });
        assert_eq!(rows.unwrap().len(), 2);
        assert_eq!(load_sessions_shared(tmp.path()).unwrap().len(), 2);
    }

    /// The time limit finds a file that an editor changed in place.
    #[cfg(unix)]
    #[test]
    fn a_settled_directory_is_swept_again_after_the_time_limit() {
        let tmp = tempdir().unwrap();
        let mut session = write_session(tmp.path(), "edited");
        age_directory(tmp.path(), 10);
        load_sessions_shared(tmp.path()).unwrap();
        session.model = Some("edited-in-place".into());
        std::fs::write(
            tmp.path().join(format!("{}.toml", session.id)),
            toml::to_string(&session).unwrap(),
        )
        .unwrap();
        assert!(load_sessions_shared(tmp.path()).unwrap()[0].model.is_none());

        with_shared_cache(tmp.path(), |cache| {
            let settled = cache.settled.as_mut().unwrap();
            settled.swept_at = settled.swept_at.checked_sub(FULL_SWEEP_INTERVAL).unwrap();
        });
        let current = load_sessions_shared(tmp.path()).unwrap();
        assert_eq!(current[0].model.as_deref(), Some("edited-in-place"));
    }

    #[test]
    fn second_load_with_unchanged_files_does_not_reparse() {
        let tmp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        write_session(tmp.path(), "work/a");
        write_session(tmp.path(), "work/b");

        let mut cache = SessionLedgerCache::new();
        let first = cache.load(tmp.path());
        assert_eq!(first.len(), 2);
        assert_eq!(cache.parse_count, 2);

        #[cfg(windows)]
        let before_metadata = CANDIDATE_PATH_METADATA_READS.with(std::cell::Cell::get);
        let second = cache.load(tmp.path());
        assert_eq!(second.len(), 2);
        assert_eq!(cache.parse_count, 2, "unchanged files must not re-parse");
        #[cfg(windows)]
        assert_eq!(
            CANDIDATE_PATH_METADATA_READS.with(std::cell::Cell::get) - before_metadata,
            0,
            "warm ordinary ledger files must reuse directory metadata"
        );
    }

    #[test]
    fn usage_read_rechecks_membership_and_in_place_changes_between_consumers() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path();
        let _home = gwt_core::test_support::ScopedGwtHome::set(dir);
        let mut first = write_session(dir, "first");
        let file = dir.join(format!("{}.toml", first.id));
        let read = SessionLedgerRead::load(dir).unwrap();
        assert_eq!(read.sessions().len(), 1);
        // Overwriting an existing file need not change the directory stamp.
        first.agent_session_id = Some("new-conversation".into());
        first.status = crate::AgentStatus::Stopped;
        std::fs::write(&file, toml::to_string(&first).unwrap()).unwrap();
        let rows = read.into_current().unwrap();
        assert_eq!(rows[0].agent_session_id, first.agent_session_id);
        assert_eq!(rows[0].status, crate::AgentStatus::Stopped);

        let read = SessionLedgerRead::load(dir).unwrap();
        let second = write_session(dir, "second");
        assert_eq!(read.into_current().unwrap().len(), 2);
        let read = SessionLedgerRead::load(dir).unwrap();
        std::fs::remove_file(file).unwrap();
        let rows = read.into_current().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, second.id);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn usage_read_detects_new_members_even_when_directory_times_match() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path();
        let _home = gwt_core::test_support::ScopedGwtHome::set(dir);
        write_session(dir, "first");
        let read = SessionLedgerRead::load(dir).unwrap();
        let directory = std::fs::File::open(dir).unwrap();
        let before = directory.metadata().unwrap().modified().unwrap();
        write_session(dir, "second");
        // Simulate a directory clock that did not advance.
        directory.set_modified(before).unwrap();
        assert_eq!(read.into_current().unwrap().len(), 2);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn usage_read_reuses_the_unchanged_sweep() {
        let tmp = tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        write_session(tmp.path(), "stable");
        let read = SessionLedgerRead::load(tmp.path()).unwrap();
        assert_eq!(read.sessions().len(), 1);
        let allocation = read.sessions().as_ptr();
        let rows = read.into_current().unwrap();
        assert_eq!(
            rows.as_ptr(),
            allocation,
            "second consumer repeated the sweep"
        );
    }

    #[test]
    fn shared_snapshots_reuse_unchanged_sessions_and_preserve_prior_versions() {
        let tmp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let mut changed = write_session(tmp.path(), "work/changed");
        let first = load_sessions_shared(tmp.path()).expect("first shared load");
        #[cfg(windows)]
        let before_metadata = CANDIDATE_PATH_METADATA_READS.with(std::cell::Cell::get);
        let lookups = DIRECTORY_CACHE_LOOKUPS.with(std::cell::Cell::get);
        let second = load_sessions_shared(tmp.path()).expect("unchanged shared load");
        assert_eq!(
            DIRECTORY_CACHE_LOOKUPS.with(std::cell::Cell::get) - lookups,
            1,
            "resolve the directory cache once per sweep, including pruning"
        );
        #[cfg(windows)]
        assert_eq!(
            CANDIDATE_PATH_METADATA_READS.with(std::cell::Cell::get) - before_metadata,
            0,
            "warm shared ledger files must reuse directory metadata"
        );
        assert_eq!(first.len(), 1);
        assert_eq!(second.len(), 1);
        assert!(Arc::ptr_eq(&first[0], &second[0]));

        changed.model = Some("changed-model-with-a-new-file-size".to_string());
        changed.save(tmp.path()).expect("save changed session");
        let updated = load_sessions_shared(tmp.path()).expect("updated shared load");
        assert_eq!(updated.len(), 1);
        assert!(!Arc::ptr_eq(&first[0], &updated[0]));
        assert!(first[0].model.is_none(), "prior snapshots remain valid");
        assert_eq!(updated[0].model, changed.model);
    }

    #[test]
    fn shared_load_at_2500_sessions_reparses_only_changed_files() {
        let tmp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let sessions_dir = tmp.path().join("sessions");
        std::fs::create_dir(&sessions_dir).unwrap();
        let mut session = crate::Session::new(
            tmp.path().join("project"),
            "work/fixture",
            crate::AgentId::Codex,
        );
        for index in 0..2500 {
            session.id = format!("fixture-{index:04}");
            std::fs::write(
                sessions_dir.join(format!("{}.toml", session.id)),
                toml::to_string(&session).unwrap(),
            )
            .unwrap();
        }

        #[cfg(unix)]
        age_directory(&sessions_dir, 10);
        for expected_attempts in [2500, 0, 0] {
            let before = with_shared_cache(&sessions_dir, |cache| cache.parse_count).0;
            assert_eq!(load_sessions(&sessions_dir).unwrap().len(), 2500);
            let attempts = with_shared_cache(&sessions_dir, |cache| cache.parse_count).0 - before;
            assert_eq!(attempts, expected_attempts);
            println!("shared ledger: sessions=2500, parse_attempts={attempts}");
        }

        // A size change guarantees invalidation even on coarse timestamp filesystems.
        // Save like every Session writer: a rename also changes the directory, which
        // may have settled by now on a slow machine.
        session.model = Some("changed-model".to_string());
        session.save(&sessions_dir).unwrap();
        // The changed directory time, not the clock, decides what follows.
        #[cfg(unix)]
        age_directory(&sessions_dir, 5);
        let before = with_shared_cache(&sessions_dir, |cache| cache.parse_count).0;
        let updated = load_sessions(&sessions_dir).unwrap();
        assert_eq!(updated.len(), 2500);
        assert_eq!(
            with_shared_cache(&sessions_dir, |cache| cache.parse_count).0 - before,
            1
        );
        assert_eq!(
            updated
                .iter()
                .find(|entry| entry.id == session.id)
                .unwrap()
                .model
                .as_deref(),
            Some("changed-model"),
        );
        println!("shared ledger: sessions=2500, changed=1, parse_attempts=1");
    }

    #[test]
    fn changed_file_is_reparsed_and_reflects_new_content() {
        let tmp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let mut session = write_session(tmp.path(), "work/a");

        let mut cache = SessionLedgerCache::new();
        assert_eq!(cache.load(tmp.path()).len(), 1);
        assert_eq!(cache.parse_count, 1);

        // Grow the file so (mtime, size) cannot collide even on coarse
        // filesystem timestamps.
        session.model = Some("claude-fable-5-with-a-long-model-name".to_string());
        session.save(tmp.path()).expect("resave session");

        let reloaded = cache.load(tmp.path());
        assert_eq!(reloaded.len(), 1);
        assert_eq!(cache.parse_count, 2, "changed file must re-parse");
        assert_eq!(
            reloaded[0].model.as_deref(),
            Some("claude-fable-5-with-a-long-model-name"),
        );
    }

    #[test]
    fn removed_and_added_files_update_the_result_set() {
        let tmp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let first = write_session(tmp.path(), "work/a");

        let mut cache = SessionLedgerCache::new();
        assert_eq!(cache.load(tmp.path()).len(), 1);

        // Remove the first ledger file and add a different one.
        let first_path = tmp.path().join(format!("{}.toml", first.id));
        let removed = std::fs::read_dir(tmp.path())
            .expect("read dir")
            .flatten()
            .find(|entry| entry.path().extension().and_then(|e| e.to_str()) == Some("toml"))
            .map(|entry| entry.path())
            .unwrap_or(first_path);
        std::fs::remove_file(&removed).expect("remove session file");
        let added = write_session(tmp.path(), "work/b");

        let reloaded = cache.load(tmp.path());
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded[0].id, added.id);
        assert_eq!(reloaded[0].branch, "work/b");
    }

    #[test]
    fn missing_directory_yields_empty_and_clears_cache() {
        let tmp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        write_session(tmp.path(), "work/a");

        let mut cache = SessionLedgerCache::new();
        assert_eq!(cache.load(tmp.path()).len(), 1);
        assert!(cache.load(&tmp.path().join("missing")).is_empty());
        // The cache must not resurrect entries from the stale directory.
        assert_eq!(cache.entries.len(), 0);
    }

    #[test]
    fn unreadable_file_does_not_hide_valid_sessions_or_reparse_until_changed() {
        let tmp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let valid = write_session(tmp.path(), "work/valid");
        let broken = tmp.path().join("broken.toml");
        std::fs::write(&broken, "id = [").unwrap();
        let legacy = tmp.path().join("missing-agent.toml");
        let mut legacy_value = toml::Value::try_from(&valid).unwrap();
        legacy_value.as_table_mut().unwrap().remove("agent_id");
        legacy_value["id"] = toml::Value::String("missing-agent".into());
        let legacy_content = toml::to_string(&legacy_value).unwrap();
        std::fs::write(&legacy, &legacy_content).unwrap();
        assert!(crate::Session::load(&legacy)
            .unwrap_err()
            .to_string()
            .contains("agent_id"));
        let mut cache = SessionLedgerCache::new();

        assert_eq!(cache.load(tmp.path())[0].id, valid.id);
        assert_eq!(cache.parse_count, 3, "count failed parse attempts too");
        assert_eq!(cache.load(tmp.path()).len(), 1);
        assert_eq!(cache.parse_count, 3, "unchanged failures must be cached");
        assert_eq!(std::fs::read_to_string(&legacy).unwrap(), legacy_content);

        for _ in 0..2 {
            assert!(load_session_candidate(tmp.path(), "broken").is_none());
            assert!(load_session_candidate(tmp.path(), "missing-agent").is_none());
        }
        assert_eq!(
            with_shared_cache(tmp.path(), |cache| cache.parse_count).0,
            2,
            "candidate reads must cache syntax and missing-agent failures"
        );

        let mut repaired = valid.clone();
        repaired.id = "broken".to_string();
        repaired.schema_version = 2;
        std::fs::write(&broken, toml::to_string(&repaired).unwrap()).unwrap();
        assert_eq!(cache.load(tmp.path()).len(), 2);
        assert_eq!(cache.parse_count, 4, "changed failures must be retried");
        for expected_attempts in [3, 4] {
            let fresh = load_session_candidate(tmp.path(), "broken").expect("repaired candidate");
            assert_eq!(fresh.schema_version, 2, "candidate returns verbatim schema");
            assert_eq!(
                with_shared_cache(tmp.path(), |cache| cache.parse_count).0,
                expected_attempts,
                "successful candidates must be read fresh even with a warm cache"
            );
        }
    }

    #[test]
    fn only_a_provable_settings_file_is_told_from_a_session() {
        let tmp = tempdir().expect("tempdir");
        for (name, content, settings) in [
            ("window-state.toml", "display_mode = 'grid'", true),
            ("launch-preferences.toml", "last_branch = 'develop'", true),
            ("incomplete.toml", "id = 'incomplete'", false),
            ("broken.toml", "id = [", false),
            ("empty.toml", "", false),
            ("damaged.toml", "worktree_path = '/tmp/repo'", false),
        ] {
            let path = tmp.path().join(name);
            std::fs::write(&path, content).unwrap();
            assert_eq!(is_settings_file(&path), settings, "{name}");
        }
        assert!(!is_settings_file(&tmp.path().join("missing.toml")));
    }

    #[test]
    fn window_preferences_and_temporary_files_are_not_session_parse_attempts() {
        let tmp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        write_session(tmp.path(), "work/valid");
        std::fs::write(
            tmp.path().join("window-state.toml"),
            "display_mode = 'grid'",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("launch-preferences.toml"),
            "last_branch = 'develop'",
        )
        .unwrap();
        std::fs::write(tmp.path().join(".tmp123.toml"), "id = [").unwrap();
        let mut cache = SessionLedgerCache::new();
        assert_eq!(cache.load(tmp.path()).len(), 1);
        assert_eq!(cache.parse_count, 1, "only session files should be parsed");
        assert_eq!(cache.load(tmp.path()).len(), 1);
        assert_eq!(
            cache.parse_count, 1,
            "preferences are cached as non-Sessions"
        );
        for _ in 0..2 {
            for id in ["window-state", "launch-preferences", ".tmp123"] {
                assert!(load_session_candidate(tmp.path(), id).is_none());
            }
        }
        assert_eq!(
            with_shared_cache(tmp.path(), |cache| cache.parse_count).0,
            0,
            "preferences and hidden temporary candidates never reach Session parsing"
        );
    }
}
