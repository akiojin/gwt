use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::files::{self, Read};
use crate::OpenError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// A snapshot is due once the log since the last one is larger than this
    /// and larger than that snapshot. So opening stays short, and the state is
    /// rewritten at most once for every time its own size was appended.
    pub log_before_snapshot: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            log_before_snapshot: 1024 * 1024,
        }
    }
}

/// What a store held when it was opened.
#[derive(Debug)]
pub struct Opened {
    pub store: Store,
    /// The latest snapshot, if there is one.
    pub snapshot: Option<Vec<u8>>,
    /// The records after it, oldest first.
    pub records: Vec<Vec<u8>>,
    pub repairs: Vec<Repair>,
}

/// Something that opening put right. No record that `append` had confirmed is
/// lost by it, unless the disk itself lost the last one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Repair {
    /// The log ended in the middle of a record. The rest was moved to `kept_in`.
    CutOffLog { kept_in: PathBuf },
    /// A snapshot was unreadable and was moved to `kept_in`. What came before it
    /// gave the same state.
    UsedOlderSnapshot { kept_in: PathBuf },
}

/// One directory of records. Its owner is the only one who may open it.
#[derive(Debug)]
pub struct Store {
    directory: PathBuf,
    settings: Settings,
    /// The number the next record gets. The first one ever is 1.
    next: u64,
    log: Option<File>,
    log_first: u64,
    log_bytes: u64,
    snapshot_bytes: u64,
    /// A write failed, so what is on disk is unknown until it is read again.
    failed: bool,
}

const LOG: &str = "log";
const SNAPSHOT: &str = "snapshot";
const UNFINISHED: &str = "unfinished";

fn file(directory: &Path, kind: &str, number: u64) -> PathBuf {
    directory.join(format!("{kind}-{number:020}"))
}

/// The numbers of the files of one kind, lowest first.
fn numbers(directory: &Path, kind: &str) -> io::Result<Vec<u64>> {
    let mut numbers = Vec::new();
    for entry in fs::read_dir(directory)? {
        let name = entry?.file_name();
        numbers.extend(
            name.to_str()
                .and_then(|name| name.strip_prefix(kind)?.strip_prefix('-'))
                .filter(|number| number.len() == 20)
                .and_then(|number| number.parse::<u64>().ok()),
        );
    }
    numbers.sort_unstable();
    Ok(numbers)
}

impl Store {
    /// Reads the records in `directory`, which is created if it is missing.
    pub fn open(directory: &Path, settings: Settings) -> Result<Opened, OpenError> {
        fs::create_dir_all(directory)?;
        let mut repairs = Vec::new();

        let mut from = 0;
        let mut snapshot = None;
        let mut unreadable = Vec::new();
        for number in numbers(directory, SNAPSHOT)?.into_iter().rev() {
            let path = file(directory, SNAPSHOT, number);
            match files::read_snapshot(number, &fs::read(&path)?) {
                Read::Whole(state) => {
                    from = number;
                    snapshot = Some(state);
                    break;
                }
                Read::Newer => return Err(OpenError::Newer { file: path }),
                Read::Broken(what) => unreadable.push((number, path, what)),
            }
        }

        let mut records = Vec::new();
        let mut next = from + 1;
        let mut torn = None;
        let logs = numbers(directory, LOG)?;
        // Logs that only hold what the snapshot already has stay unread.
        let needed: Vec<u64> = logs.into_iter().filter(|first| *first > from).collect();
        for (index, first) in needed.iter().enumerate() {
            let path = file(directory, LOG, *first);
            let damaged = |what| OpenError::Damaged {
                file: path.clone(),
                what,
            };
            if *first != next {
                return Err(damaged(format!("record {next} is missing before it")));
            }
            let bytes = fs::read(&path)?;
            let log = match files::read_log(*first, &bytes) {
                Read::Whole(log) => log,
                Read::Newer => return Err(OpenError::Newer { file: path }),
                Read::Broken(what) => return Err(damaged(what)),
            };
            next += log.records.len() as u64;
            records.extend(log.records);
            if let Some(at) = log.torn_at {
                if index + 1 < needed.len() {
                    return Err(damaged(format!("record {next} is unreadable")));
                }
                torn = Some((path, bytes, at));
            }
        }
        for (number, file, what) in &unreadable {
            // A state from before the first record is in no record.
            let nothing_before = *number == 0 && snapshot.is_none();
            if next <= *number || nothing_before {
                return Err(OpenError::Damaged {
                    file: file.clone(),
                    what: what.clone(),
                });
            }
        }

        // Everything could be read. Only now is anything changed.
        let _ = fs::remove_file(directory.join(UNFINISHED));
        for (number, path, _) in unreadable {
            // Out of the way, or it would count as the one to fall back on.
            let kept_in = directory.join(format!("unreadable-{number:020}"));
            fs::rename(path, &kept_in)?;
            files::sync_directory(directory)?;
            repairs.push(Repair::UsedOlderSnapshot { kept_in });
        }
        if let Some((path, bytes, at)) = torn {
            let kept_in = path.with_file_name(format!("cut-off-{next:020}"));
            write_whole(&kept_in, &bytes[at..])?;
            files::sync_directory(directory)?;
            let log = OpenOptions::new().write(true).open(&path)?;
            log.set_len(at as u64)?;
            log.sync_all()?;
            repairs.push(Repair::CutOffLog { kept_in });
        }
        let log_bytes = needed
            .iter()
            .map(|first| Ok(fs::metadata(file(directory, LOG, *first))?.len()))
            .sum::<io::Result<u64>>()?;
        let store = Store {
            directory: directory.to_owned(),
            settings,
            next,
            log: None,
            log_first: needed.last().copied().unwrap_or(next),
            log_bytes,
            snapshot_bytes: snapshot.as_ref().map_or(0, |state| state.len() as u64),
            failed: false,
        };
        Ok(Opened {
            store,
            snapshot,
            records,
            repairs,
        })
    }

    /// Saves records in this order. When this returns `Ok`, all of them are on
    /// disk. After a crash a record is there as a whole or not at all, and none
    /// is there without the ones before it. What belongs together goes into one
    /// record. A record must not contain a line break.
    ///
    /// After an error the store takes nothing more: only opening it again shows
    /// what was saved.
    pub fn append<R: AsRef<[u8]>>(&mut self, records: &[R]) -> io::Result<()> {
        self.usable()?;
        if records.is_empty() {
            return Ok(());
        }
        if records
            .iter()
            .any(|record| record.as_ref().contains(&b'\n'))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a record must not contain a line break",
            ));
        }
        let mut bytes = Vec::new();
        for (number, record) in (self.next..).zip(records) {
            bytes.extend_from_slice(&files::line(number, self.next - 1, record.as_ref()));
        }
        self.failed = true;
        let written = self.write_to_log(bytes)?;
        self.failed = false;
        self.next += records.len() as u64;
        self.log_bytes += written;
        Ok(())
    }

    fn write_to_log(&mut self, lines: Vec<u8>) -> io::Result<u64> {
        let mut bytes = lines;
        let log = match &mut self.log {
            Some(log) => log,
            None => {
                let path = file(&self.directory, LOG, self.log_first);
                let log = OpenOptions::new().append(true).create(true).open(path)?;
                files::sync_directory(&self.directory)?;
                if log.metadata()?.len() == 0 {
                    bytes.splice(0..0, files::log_head());
                }
                self.log.insert(log)
            }
        };
        log.write_all(&bytes)?;
        log.sync_data()?;
        Ok(bytes.len() as u64)
    }

    /// Whether it is time to hand in the state.
    pub fn snapshot_is_due(&self) -> bool {
        self.log_bytes > self.settings.log_before_snapshot.max(self.snapshot_bytes)
    }

    /// Saves the state that all records so far add up to. Opening then starts
    /// from it. The snapshot before it and the records since then are kept, so
    /// one unreadable snapshot costs nothing. Anything older is removed.
    ///
    /// An error here loses nothing: the records are still there. If the store
    /// takes no more records after it, it must be opened again.
    pub fn snapshot(&mut self, state: &[u8]) -> io::Result<()> {
        self.usable()?;
        if state.contains(&b'\n') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a state must not contain a line break",
            ));
        }
        let number = self.next - 1;
        let unfinished = self.directory.join(UNFINISHED);
        write_whole(&unfinished, &files::snapshot(number, state))?;
        // From here on the next opening may start from this snapshot, and would
        // not look at records added to the log before it.
        self.failed = true;
        fs::rename(&unfinished, file(&self.directory, SNAPSHOT, number))?;
        files::sync_directory(&self.directory)?;
        self.failed = false;

        self.log = None;
        self.log_first = self.next;
        self.log_bytes = 0;
        self.snapshot_bytes = state.len() as u64;
        // What cannot be removed now is removed after the next snapshot.
        let _ = self.remove_old();
        Ok(())
    }

    fn remove_old(&self) -> io::Result<()> {
        let snapshots = numbers(&self.directory, SNAPSHOT)?;
        let Some(oldest) = snapshots.iter().rev().nth(1).copied() else {
            return Ok(());
        };
        for number in snapshots.into_iter().filter(|number| *number < oldest) {
            fs::remove_file(file(&self.directory, SNAPSHOT, number))?;
        }
        for first in numbers(&self.directory, LOG)? {
            if first <= oldest {
                fs::remove_file(file(&self.directory, LOG, first))?;
            }
        }
        Ok(())
    }

    fn usable(&self) -> io::Result<()> {
        if self.failed {
            return Err(io::Error::other(
                "an earlier write failed; the store must be opened again",
            ));
        }
        Ok(())
    }
}

fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}
