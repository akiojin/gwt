//! Incremental parsing of local provider JSONL files.

use std::{
    collections::HashMap,
    fs::{DirEntry, File, Metadata},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

pub(crate) struct JsonlCache<T> {
    files: HashMap<PathBuf, CachedFile<T>>,
    bytes_read: u64,
    #[cfg(test)]
    pub(crate) opened: usize,
}

impl<T> Default for JsonlCache<T> {
    fn default() -> Self {
        Self {
            files: HashMap::new(),
            bytes_read: 0,
            #[cfg(test)]
            opened: 0,
        }
    }
}

/// A transcript as this poll's directory listing saw it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ListedFile {
    pub(crate) path: PathBuf,
    pub(crate) modified: SystemTime,
    pub(crate) len: u64,
    /// Which file this is, where a listing can tell.
    identity: Option<(u64, u64)>,
}

impl ListedFile {
    pub(crate) fn new(path: PathBuf, metadata: &Metadata) -> Option<Self> {
        Some(Self {
            path,
            modified: metadata.modified().ok()?,
            len: metadata.len(),
            #[cfg(unix)]
            identity: Some(unix_identity(metadata)),
            #[cfg(not(unix))]
            identity: None,
        })
    }

    pub(crate) fn of(path: PathBuf, entry: &DirEntry) -> Option<Self> {
        // The entry of a link tells about the link, not about the transcript.
        let metadata = match entry.file_type() {
            Ok(kind) if !kind.is_symlink() => entry.metadata(),
            _ => std::fs::metadata(&path),
        };
        Self::new(path, &metadata.ok()?)
    }
}

/// What earlier listings of one home said about its transcripts. A host keeps
/// thousands that ended long ago, and a stat of each on every poll costs more
/// than reading the few that grew (Issue #8121).
#[derive(Default)]
pub(crate) struct ListingMemory {
    known: HashMap<PathBuf, ListedFile>,
    folders: HashMap<PathBuf, Folder>,
    listed_at: Option<Instant>,
    stated_all_at: Option<Instant>,
    stated_recent_at: Option<Instant>,
}

/// A transcript that nobody wrote for this long belongs to a conversation that
/// ended, unless its Session is still open.
const SETTLED_TRANSCRIPT_AGE: Duration = Duration::from_secs(10 * 60);
/// Look again after this long at every transcript that was written within
/// [`RECENT_TRANSCRIPT_AGE`], for a conversation that goes on outside gwt.
const RECENT_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// People go on with what they worked on today far more often than with what
/// ended weeks ago, and nearly all of a host's transcripts are the latter.
const RECENT_TRANSCRIPT_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// Look at the older ones too after this long.
const LISTING_INTERVAL: Duration = Duration::from_secs(30 * 60);

impl ListingMemory {
    /// Look at the transcripts of the last day in the next listing.
    pub(crate) fn look_at_recent(&mut self) {
        self.stated_recent_at = None;
    }

    /// List with `list`, which asks [`Listing`] about each file. A file that
    /// `may_grow`, that is new or that was written lately is always stat'ed.
    pub(crate) fn list(
        &mut self,
        now: (SystemTime, Instant),
        may_grow: impl Fn(&Path) -> bool,
        list: impl FnOnce(&mut Listing) -> Vec<ListedFile>,
    ) -> Vec<ListedFile> {
        let (now, instant) = now;
        let due = |last: Option<Instant>, interval| {
            last.is_none_or(|at| instant.saturating_duration_since(at) >= interval)
        };
        // While nobody listed, a conversation can have been opened and ended.
        let stat_all =
            due(self.stated_all_at, LISTING_INTERVAL) || due(self.listed_at, RECENT_INTERVAL);
        self.listed_at = Some(instant);
        let stat_recent = stat_all || due(self.stated_recent_at, RECENT_INTERVAL);
        if stat_all {
            self.stated_all_at = Some(instant);
            self.known.clear();
            self.folders.clear();
        }
        if stat_recent {
            self.stated_recent_at = Some(instant);
        }
        let settled_age = if stat_recent {
            RECENT_TRANSCRIPT_AGE
        } else {
            SETTLED_TRANSCRIPT_AGE
        };
        let known = std::mem::take(&mut self.known);
        let mut listing = Listing {
            now,
            settled: &|path| {
                known
                    .get(path)
                    .filter(|known| {
                        now.duration_since(known.modified)
                            .is_ok_and(|age| age >= settled_age)
                            && !may_grow(path)
                    })
                    .cloned()
            },
            known_folders: std::mem::take(&mut self.folders),
            folders: HashMap::new(),
        };
        let files = list(&mut listing);
        self.folders = listing.folders;
        self.known = files
            .iter()
            .map(|file| (file.path.clone(), file.clone()))
            .collect();
        files
    }
}

/// The transcripts in one folder, as it was when it had this modification time.
struct Folder {
    modified: SystemTime,
    transcripts: Vec<PathBuf>,
}

/// Longer than one tick of any supported filesystem clock: a file that came in
/// the same tick as the folder's time would otherwise stay unseen.
const FOLDER_SETTLE: Duration = Duration::from_secs(2);

/// One listing: answers from what the earlier ones said where that still holds.
pub(crate) struct Listing<'a> {
    now: SystemTime,
    settled: &'a dyn Fn(&Path) -> Option<ListedFile>,
    known_folders: HashMap<PathBuf, Folder>,
    folders: HashMap<PathBuf, Folder>,
}

impl Listing<'_> {
    /// A listing that asks the filesystem about everything.
    pub(crate) fn afresh<T>(list: impl FnOnce(&mut Listing) -> T) -> T {
        list(&mut Listing {
            now: SystemTime::now(),
            settled: &|_| None,
            known_folders: HashMap::new(),
            folders: HashMap::new(),
        })
    }

    pub(crate) fn file(&self, path: PathBuf, entry: &DirEntry) -> Option<ListedFile> {
        (self.settled)(&path).or_else(|| ListedFile::of(path, entry))
    }

    /// The `*.jsonl` files right in `folder`. A host has a folder for every
    /// worktree it ever had, and a new file moves the folder's time: one stat
    /// of the folder replaces opening and reading it (Issue #8121).
    pub(crate) fn transcripts_in(&mut self, folder: PathBuf, all: &mut Vec<ListedFile>) {
        // Windows may write the time of a folder later than its files.
        let modified = if cfg!(unix) {
            let Ok(metadata) = std::fs::metadata(&folder) else {
                return;
            };
            if !metadata.is_dir() {
                return;
            }
            metadata.modified().ok()
        } else {
            None
        };
        if let Some(known) = self
            .known_folders
            .remove(&folder)
            .filter(|known| Some(known.modified) == modified)
        {
            for path in &known.transcripts {
                all.extend((self.settled)(path).or_else(|| {
                    let metadata = std::fs::metadata(path).ok()?;
                    ListedFile::new(path.clone(), &metadata)
                }));
            }
            self.folders.insert(folder, known);
            return;
        }
        let Ok(entries) = std::fs::read_dir(&folder) else {
            return;
        };
        let mut transcripts = Vec::new();
        let mut complete = true;
        for entry in entries {
            let Ok(entry) = entry else {
                complete = false;
                continue;
            };
            let path = entry.path();
            if path.extension().is_some_and(|end| end == "jsonl") {
                transcripts.push(path.clone());
                all.extend(self.file(path, &entry));
            }
        }
        let settled = |modified: &SystemTime| {
            self.now
                .duration_since(*modified)
                .is_ok_and(|age| age >= FOLDER_SETTLE)
        };
        if let Some(modified) = modified.filter(|modified| complete && settled(modified)) {
            self.folders.insert(
                folder,
                Folder {
                    modified,
                    transcripts,
                },
            );
        }
    }
}

/// Newest first; equal times keep the order of the listing.
pub(crate) fn sort_newest_first(files: &mut [ListedFile]) {
    files.sort_by_key(|file| std::cmp::Reverse(file.modified));
}

impl<T: Default> JsonlCache<T> {
    /// Like [`Self::read`], for a file that this poll just listed. A host keeps
    /// the transcript of every conversation, and nearly all of them ended long
    /// ago: one that is listed as it was read is not opened (Issue #8121).
    pub(crate) fn read_listed(
        &mut self,
        file: &ListedFile,
        apply: impl FnMut(&mut T, &str),
    ) -> Option<&T> {
        let unchanged = self.files.get(&file.path).is_some_and(|cached| {
            cached.version.modified == Some(file.modified)
                && cached.version.len == file.len
                && file
                    .identity
                    .is_none_or(|identity| identity == cached.version.identity)
        });
        if unchanged {
            return self.cached(&file.path);
        }
        self.read(&file.path, apply)
    }

    /// Cache parsed state, retaining only the last unterminated line as text.
    /// Provider JSONL files are append-only; a changed length on the same file
    /// identity is treated as append unless the file became shorter.
    pub(crate) fn read(&mut self, path: &Path, mut apply: impl FnMut(&mut T, &str)) -> Option<&T> {
        #[cfg(test)]
        {
            self.opened += 1;
        }
        // Remove first so failures cannot return an old aggregate. Open even
        // unchanged files to check that they remain readable.
        let previous = self.files.remove(path);
        let mut file = File::open(path).ok()?;
        let version = FileVersion::read(&file).ok()?;
        let mut cached = match previous {
            Some(previous) if previous.version == version && version.modified.is_some() => {
                self.files.insert(path.to_path_buf(), previous);
                return self.files.get(path).map(|cached| &cached.value);
            }
            Some(previous)
                if previous.version.same_file(&version) && version.len > previous.offset =>
            {
                previous
            }
            _ => CachedFile::new(version),
        };
        if !cached
            .read_to(&mut file, version.len, &mut self.bytes_read, &mut apply)
            .ok()?
        {
            // A previously valid JSON value without a newline was extended
            // (for example `1` became `12`). Rebuild rather than count both.
            cached = CachedFile::new(version);
            cached
                .read_to(&mut file, version.len, &mut self.bytes_read, &mut apply)
                .ok()?;
        }
        cached.version = version;
        self.files.insert(path.to_path_buf(), cached);
        self.files.get(path).map(|cached| &cached.value)
    }

    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&Path) -> bool) {
        self.files.retain(|path, _| keep(path));
    }

    /// Inspect the frozen result of an earlier read without observing new bytes.
    pub(crate) fn cached(&self, path: &Path) -> Option<&T> {
        self.files.get(path).map(|cached| &cached.value)
    }

    pub(crate) fn bytes_read(&self) -> u64 {
        self.bytes_read
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileVersion {
    len: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    identity: (u64, u64),
}

impl FileVersion {
    fn read(file: &File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file"));
        }
        Ok(Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
            created: metadata.created().ok(),
            identity: file_identity(file, &metadata)?,
        })
    }

    fn same_file(&self, other: &Self) -> bool {
        self.identity == other.identity && self.created == other.created
    }
}

#[cfg(unix)]
fn unix_identity(metadata: &Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (metadata.dev(), metadata.ino())
}

#[cfg(unix)]
fn file_identity(_file: &File, metadata: &Metadata) -> io::Result<(u64, u64)> {
    Ok(unix_identity(metadata))
}

#[cfg(windows)]
fn file_identity(file: &File, _metadata: &Metadata) -> io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION},
    };

    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the live File owns the handle and information is valid output storage.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut information) }
        .map_err(io::Error::other)?;
    Ok((
        u64::from(information.dwVolumeSerialNumber),
        (u64::from(information.nFileIndexHigh) << 32) | u64::from(information.nFileIndexLow),
    ))
}

#[cfg(not(any(unix, windows)))]
fn file_identity(_file: &File, _metadata: &Metadata) -> io::Result<(u64, u64)> {
    Ok((0, 0))
}

struct CachedFile<T> {
    version: FileVersion,
    offset: u64,
    value: T,
    tail: Vec<u8>,
    tail_applied: bool,
}

impl<T: Default> CachedFile<T> {
    fn new(version: FileVersion) -> Self {
        Self {
            version,
            offset: 0,
            value: T::default(),
            tail: Vec::new(),
            tail_applied: false,
        }
    }

    /// Return false when an already applied final value needs rebuilding.
    fn read_to(
        &mut self,
        file: &mut File,
        end: u64,
        bytes_read: &mut u64,
        apply: &mut impl FnMut(&mut T, &str),
    ) -> io::Result<bool> {
        file.seek(SeekFrom::Start(self.offset))?;
        let mut reader = file.take(end - self.offset);
        // A transcript is often megabytes, and an append is a few lines.
        let mut buffer = vec![0; (end - self.offset).clamp(1, 64 * 1024) as usize];
        loop {
            let count = reader.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            *bytes_read += count as u64;
            self.offset += count as u64;
            let mut rest = &buffer[..count];
            while !rest.is_empty() {
                let end = memchr::memchr(b'\n', rest).map_or(rest.len(), |at| at + 1);
                let (part, after) = rest.split_at(end);
                rest = after;
                if self.tail_applied && part.iter().any(|byte| !byte.is_ascii_whitespace()) {
                    return Ok(false);
                }
                self.tail.extend_from_slice(part);
                if part.last() == Some(&b'\n') {
                    if !self.tail_applied {
                        // One damaged character must not hide the other lines.
                        let line = String::from_utf8_lossy(&self.tail);
                        apply(&mut self.value, line.trim_end_matches(['\r', '\n']));
                    }
                    self.tail.clear();
                    self.tail_applied = false;
                }
            }
        }
        if self.offset != end {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "file truncated",
            ));
        }
        // A provider can pause in the middle of a character. A damaged one is
        // replaced once the line is complete.
        let Ok(tail) = std::str::from_utf8(&self.tail) else {
            return Ok(true);
        };
        // Existing provider readers accept a complete final JSON value even
        // without a newline. Defer incomplete JSON until later appended bytes.
        if !self.tail_applied && serde_json::from_str::<serde_json::Value>(tail).is_ok() {
            apply(&mut self.value, tail);
            self.tail_applied = true;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs::{self, File, FileTimes, OpenOptions},
        io::Write,
        path::Path,
        time::{Duration, SystemTime},
    };

    use super::*;

    fn append(path: &Path, text: impl AsRef<[u8]>) {
        OpenOptions::new()
            .append(true)
            .open(path)
            .unwrap()
            .write_all(text.as_ref())
            .unwrap();
    }

    fn read(cache: &mut JsonlCache<Vec<u64>>, path: &Path) -> Option<Vec<u64>> {
        cache
            .read(path, |values, line| {
                if let Ok(value) = serde_json::from_str::<u64>(line) {
                    values.push(value);
                }
            })
            .cloned()
    }

    /// Issue #8121: a listing asks the filesystem only about transcripts that
    /// can have changed.
    #[test]
    fn a_transcript_of_an_ended_conversation_is_not_looked_at_on_every_poll() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str, age: Duration| {
            let path = dir.path().join(name);
            std::fs::write(&path, text).unwrap();
            let file = File::options().write(true).open(&path).unwrap();
            file.set_modified(SystemTime::now() - age).unwrap();
        };
        let old = SETTLED_TRANSCRIPT_AGE * 2;
        for name in ["ended", "open", "gone"] {
            write(name, "1", old);
        }
        write("long ago", "1", RECENT_TRANSCRIPT_AGE * 2);
        write("recent", "1", Duration::ZERO);
        let mut memory = ListingMemory::default();
        let start = Instant::now();
        let mut lengths = |after: Duration| {
            let now = (SystemTime::now(), start + after);
            let files = memory.list(
                now,
                |path| path.ends_with("open"),
                |list| {
                    std::fs::read_dir(dir.path())
                        .unwrap()
                        .flatten()
                        .filter_map(|entry| list.file(entry.path(), &entry))
                        .collect()
                },
            );
            files
                .into_iter()
                .map(|file| (file.path.file_name().unwrap().to_owned(), file.len))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        let expected = |rows: &[(&str, u64)]| {
            rows.iter()
                .map(|(name, len)| (std::ffi::OsString::from(name), *len))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        let expected = |long_ago, rows: &[(&str, u64)]| {
            let mut all = expected(rows);
            all.insert("long ago".into(), long_ago);
            all
        };
        let first = expected(1, &[("ended", 1), ("open", 1), ("gone", 1), ("recent", 1)]);
        assert_eq!(lengths(Duration::ZERO), first);

        for name in ["ended", "open", "recent"] {
            write(name, "22", old);
        }
        write("long ago", "22", old);
        write("new", "22", old);
        std::fs::remove_file(dir.path().join("gone")).unwrap();
        let soon = expected(1, &[("ended", 1), ("open", 2), ("recent", 2), ("new", 2)]);
        assert_eq!(lengths(Duration::from_secs(15)), soon);

        let rows = [("ended", 2), ("open", 2), ("recent", 2), ("new", 2)];
        assert_eq!(lengths(RECENT_INTERVAL), expected(1, &rows));
        let minute = Duration::from_secs(60);
        for minutes in [9, 13, 17, 21, 25, 29] {
            assert_eq!(lengths(minute * minutes), expected(1, &rows));
        }
        assert_eq!(lengths(LISTING_INTERVAL), expected(2, &rows));

        // Nobody listed for a while: what was open in between is not known.
        write("long ago", "333", old);
        assert_eq!(lengths(LISTING_INTERVAL + minute), expected(2, &rows));
        let later = LISTING_INTERVAL + minute + RECENT_INTERVAL;
        assert_eq!(lengths(later), expected(3, &rows));
    }

    /// Issue #8121: a folder that nobody added to answers without being opened,
    /// and one that got a transcript, or lost one, is read again.
    #[cfg(unix)]
    #[test]
    fn a_folder_is_read_again_only_after_its_own_time_moved() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("project");
        fs::create_dir(&folder).unwrap();
        let old = SystemTime::now() - SETTLED_TRANSCRIPT_AGE * 2;
        let write = |name: &str, text: &str| {
            let path = folder.join(name);
            fs::write(&path, text).unwrap();
            let file = File::options().write(true).open(&path).unwrap();
            file.set_modified(old).unwrap();
        };
        let settle = |age| {
            let folder = File::open(&folder).unwrap();
            folder.set_modified(SystemTime::now() - age).unwrap();
        };
        write("first.jsonl", "1");
        write("notes.txt", "1");
        let mut memory = ListingMemory::default();
        let start = Instant::now();
        let names = |memory: &mut ListingMemory| {
            let open = |path: &Path| path.ends_with("second.jsonl");
            let files = memory.list((SystemTime::now(), start), open, |list| {
                let mut all = Vec::new();
                list.transcripts_in(folder.clone(), &mut all);
                list.transcripts_in(dir.path().join("gone"), &mut all);
                all
            });
            let mut names: Vec<_> = files
                .iter()
                .map(|file| (file.path.file_name().unwrap().to_owned(), file.len))
                .collect();
            names.sort();
            names
        };
        let expected = |rows: &[(&str, u64)]| -> Vec<(std::ffi::OsString, u64)> {
            rows.iter()
                .map(|(name, len)| ((*name).into(), *len))
                .collect()
        };
        // Its time is too fresh to vouch for anything yet.
        assert_eq!(names(&mut memory), expected(&[("first.jsonl", 1)]));
        assert!(memory.folders.is_empty());

        write("second.jsonl", "1");
        settle(FOLDER_SETTLE * 3);
        let both = expected(&[("first.jsonl", 1), ("second.jsonl", 1)]);
        assert_eq!(names(&mut memory), both);
        assert_eq!(memory.folders[&folder].transcripts.len(), 2);

        // An open conversation grows without moving the folder's time.
        write("second.jsonl", "22");
        settle(FOLDER_SETTLE * 3 + Duration::from_secs(1));
        let _ = names(&mut memory);
        write("second.jsonl", "333");
        assert_eq!(
            names(&mut memory),
            expected(&[("first.jsonl", 1), ("second.jsonl", 3)])
        );

        // Nothing but the folder's time says that a file came.
        let time = fs::metadata(&folder).unwrap().modified().unwrap();
        write("third.jsonl", "1");
        File::open(&folder).unwrap().set_modified(time).unwrap();
        assert_eq!(
            names(&mut memory),
            expected(&[("first.jsonl", 1), ("second.jsonl", 3)])
        );

        settle(FOLDER_SETTLE * 3);
        fs::remove_file(folder.join("first.jsonl")).unwrap();
        assert_eq!(
            names(&mut memory),
            expected(&[("second.jsonl", 3), ("third.jsonl", 1)])
        );
    }

    #[test]
    fn unchanged_files_read_no_text_and_appends_read_only_new_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        fs::write(&path, "1\n").unwrap();
        let mut cache = JsonlCache::default();

        assert_eq!(read(&mut cache, &path), Some(vec![1]));
        assert_eq!(cache.bytes_read(), 2);
        assert_eq!(read(&mut cache, &path), Some(vec![1]));
        assert_eq!(cache.bytes_read(), 2);

        append(&path, "2\n3");
        assert_eq!(read(&mut cache, &path), Some(vec![1, 2, 3]));
        assert_eq!(cache.bytes_read(), 5);
        append(&path, " \r\n4\n");
        assert_eq!(read(&mut cache, &path), Some(vec![1, 2, 3, 4]));
        assert_eq!(cache.bytes_read(), 10);
    }

    #[test]
    fn incomplete_tail_is_completed_once_without_rereading_old_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        fs::write(&path, b"1\n{\"n\":2,\"label\":\"\xc3").unwrap();
        let mut cache = JsonlCache::<Vec<u64>>::default();
        let apply = |values: &mut Vec<u64>, line: &str| {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(line) {
                values.push(value.as_u64().or_else(|| value["n"].as_u64()).unwrap());
            }
        };

        assert_eq!(cache.read(&path, apply), Some(&vec![1]));
        append(&path, b"\xa9\"}");
        assert_eq!(cache.read(&path, apply), Some(&vec![1, 2]));
        assert_eq!(cache.read(&path, apply), Some(&vec![1, 2]));
        append(&path, "\n3\n");
        assert_eq!(cache.read(&path, apply), Some(&vec![1, 2, 3]));
        assert_eq!(cache.bytes_read(), fs::metadata(&path).unwrap().len());
    }

    #[test]
    fn extending_an_applied_unterminated_value_rebuilds_the_aggregate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        fs::write(&path, "1").unwrap();
        let mut cache = JsonlCache::default();

        assert_eq!(read(&mut cache, &path), Some(vec![1]));
        append(&path, "2\n");
        assert_eq!(read(&mut cache, &path), Some(vec![12]));
    }

    #[test]
    fn truncation_same_size_rewrite_and_replacement_rebuild() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        fs::write(&path, "1\n2\n").unwrap();
        let mut cache = JsonlCache::default();
        assert_eq!(read(&mut cache, &path), Some(vec![1, 2]));

        fs::write(&path, "3\n").unwrap();
        let old_time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(FileTimes::new().set_modified(old_time))
            .unwrap();
        assert_eq!(read(&mut cache, &path), Some(vec![3]));

        fs::write(&path, "4\n").unwrap();
        assert_eq!(read(&mut cache, &path), Some(vec![4]));

        let replacement = dir.path().join("replacement.jsonl");
        fs::write(&replacement, "5\n").unwrap();
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        File::options()
            .write(true)
            .open(&replacement)
            .unwrap()
            .set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        fs::remove_file(&path).unwrap();
        fs::rename(replacement, &path).unwrap();
        assert_eq!(read(&mut cache, &path), Some(vec![5]));
    }

    #[cfg(unix)]
    fn list(path: &Path) -> ListedFile {
        fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .find(|entry| entry.path() == path)
            .and_then(|entry| ListedFile::of(entry.path(), &entry))
            .unwrap()
    }

    #[cfg(unix)]
    fn write_at(path: &Path, text: &str, modified: SystemTime) {
        fs::write(path, text).unwrap();
        let file = File::options().write(true).open(path).unwrap();
        file.set_modified(modified).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_replaced_transcript_of_the_same_time_and_length_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let replacement = dir.path().join("replacement.jsonl");
        let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        write_at(&path, "1\n", modified);
        write_at(&replacement, "2\n", modified);
        let mut cache = JsonlCache::<Vec<u64>>::default();
        let mut read = |file: &ListedFile| {
            let values = cache.read_listed(file, |values, line| values.push(line.parse().unwrap()));
            (values.cloned(), cache.opened)
        };
        assert_eq!(read(&list(&path)), (Some(vec![1]), 1));
        assert_eq!(read(&list(&path)), (Some(vec![1]), 1));

        fs::rename(&replacement, &path).unwrap();
        assert_eq!(read(&list(&path)), (Some(vec![2]), 2));
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_transcript_is_listed_as_the_file_it_points_to() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.jsonl");
        let link = dir.path().join("link.jsonl");
        let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        write_at(&target, "1\n2\n", modified);
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let listed = list(&link);
        assert_eq!((listed.modified, listed.len), (modified, 4));
    }

    #[test]
    fn missing_and_non_file_paths_do_not_serve_stale_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        fs::write(&path, "1\n").unwrap();
        let mut cache = JsonlCache::default();
        assert_eq!(read(&mut cache, &path), Some(vec![1]));
        fs::remove_file(&path).unwrap();
        assert_eq!(read(&mut cache, &path), None);
        fs::create_dir(&path).unwrap();
        assert_eq!(read(&mut cache, &path), None);
        fs::remove_dir(&path).unwrap();
        fs::write(&path, "2\n").unwrap();
        assert_eq!(read(&mut cache, &path), Some(vec![2]));
    }

    /// One damaged character used to hide the whole conversation.
    #[test]
    fn a_damaged_character_hides_only_its_own_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        fs::write(&path, b"1\n\xff\n2\n").unwrap();
        let mut cache = JsonlCache::default();
        assert_eq!(read(&mut cache, &path), Some(vec![1, 2]));
        append(&path, b"\xff");
        assert_eq!(read(&mut cache, &path), Some(vec![1, 2]));
        append(&path, b"\n3\n");
        assert_eq!(read(&mut cache, &path), Some(vec![1, 2, 3]));
        assert_eq!(cache.bytes_read(), fs::metadata(&path).unwrap().len());
    }
}
