//! The two kinds of file. Both start with a line that names the format, so a
//! later version can be told from damage.

use std::fs::File;
use std::io;
use std::path::Path;

const FORMAT: &str = "gwt-records";
const VERSION: u32 = 1;

/// What a file turned out to be.
pub(crate) enum Read<T> {
    Whole(T),
    Newer,
    Broken(String),
}

fn checksum(number: u64, saved: u64, bytes: &[u8]) -> u32 {
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&number.to_le_bytes());
    hasher.update(&saved.to_le_bytes());
    hasher.update(bytes);
    hasher.finalize()
}

fn head(kind: &str) -> String {
    format!("{FORMAT} {VERSION} {kind}\n")
}

enum Head<'a> {
    Known(&'a [u8]),
    Newer,
    Broken,
}

fn after_head<'a>(kind: &str, bytes: &'a [u8]) -> Head<'a> {
    if let Some(rest) = bytes.strip_prefix(head(kind).as_bytes()) {
        return Head::Known(rest);
    }
    let line = bytes.split(|byte| *byte == b'\n').next().unwrap_or(bytes);
    let version = std::str::from_utf8(line)
        .ok()
        .filter(|line| line.len() < bytes.len())
        .and_then(|line| line.strip_prefix(FORMAT)?.trim_start().split(' ').next())
        .and_then(|version| version.parse::<u32>().ok());
    match version {
        Some(version) if version > VERSION => Head::Newer,
        _ => Head::Broken,
    }
}

/// One line: number, how far the log was saved when it was written, checksum,
/// content.
pub(crate) fn line(number: u64, saved: u64, content: &[u8]) -> Vec<u8> {
    let sum = checksum(number, saved, content);
    let mut line = format!("{number} {saved} {sum:08x} ").into_bytes();
    line.extend_from_slice(content);
    line.push(b'\n');
    line
}

pub(crate) fn log_head() -> Vec<u8> {
    head("log").into_bytes()
}

struct Line<'a> {
    number: u64,
    saved: u64,
    content: &'a [u8],
}

/// Two numbers, a checksum and the spaces after them are never longer.
const LONGEST_START: usize = 20 + 1 + 20 + 1 + 8 + 1;

fn read_line(line: &[u8]) -> Option<Line<'_>> {
    let start = &line[..line.len().min(LONGEST_START)];
    let mut parts = start.splitn(4, |byte| *byte == b' ');
    let mut text = || std::str::from_utf8(parts.next()?).ok();
    let number = text()?.parse().ok()?;
    let saved = text()?.parse().ok()?;
    let sum = u32::from_str_radix(text()?, 16).ok()?;
    let content = &line[start.len() - parts.next()?.len()..];
    (checksum(number, saved, content) == sum).then_some(Line {
        number,
        saved,
        content,
    })
}

pub(crate) struct Log {
    pub(crate) records: Vec<Vec<u8>>,
    /// Where the readable part ends, if something unreadable follows it.
    pub(crate) torn_at: Option<usize>,
}

/// Reads a log whose first record has the number `first`. What a crash cut off
/// had never been confirmed, so the log just ends before it. If a later line
/// says that the unreadable part had been saved, the file is damaged.
pub(crate) fn read_log(first: u64, bytes: &[u8]) -> Read<Log> {
    let mut log = Log {
        records: Vec::new(),
        torn_at: None,
    };
    let mut at = match after_head("log", bytes) {
        Head::Known(rest) => bytes.len() - rest.len(),
        Head::Newer => return Read::Newer,
        // Created, and never written to.
        Head::Broken if bytes.is_empty() => return Read::Whole(log),
        Head::Broken => return end_of_log(log, first, bytes, 0),
    };
    while at < bytes.len() {
        let expected = first + log.records.len() as u64;
        let end = bytes[at..].iter().position(|byte| *byte == b'\n');
        let found = end.and_then(|end| Some((end, read_line(&bytes[at..at + end])?)));
        match found {
            Some((end, line)) if line.number == expected => {
                log.records.push(line.content.to_vec());
                at += end + 1;
            }
            _ => return end_of_log(log, expected, bytes, at),
        }
    }
    Read::Whole(log)
}

fn end_of_log(mut log: Log, expected: u64, bytes: &[u8], at: usize) -> Read<Log> {
    // A crash does not put anything in front of a whole record either.
    // A record is looked for everywhere, because the line end before it may be
    // what became unreadable.
    let finished = bytes.iter().rposition(|byte| *byte == b'\n');
    let rest = finished.and_then(|end| bytes.get(at..end)).unwrap_or(&[]);
    let was_saved = rest.split(|byte| *byte == b'\n').any(|line| {
        (0..line.len())
            .filter_map(|start| read_line(&line[start..]))
            .any(|line| line.saved >= expected || line.number == expected)
    });
    if was_saved {
        return Read::Broken(format!("record {expected} is unreadable"));
    }
    log.torn_at = Some(at);
    Read::Whole(log)
}

/// A snapshot holds everything up to and including the record `number`.
pub(crate) fn snapshot(number: u64, state: &[u8]) -> Vec<u8> {
    let mut bytes = head("snapshot").into_bytes();
    bytes.extend_from_slice(&line(number, number, state));
    bytes
}

pub(crate) fn read_snapshot(number: u64, bytes: &[u8]) -> Read<Vec<u8>> {
    match after_head("snapshot", bytes) {
        Head::Known(rest) => match rest.strip_suffix(b"\n").and_then(read_line) {
            Some(line) if line.number == number => Read::Whole(line.content.to_vec()),
            _ => Read::Broken("its content is unreadable".into()),
        },
        Head::Newer => Read::Newer,
        Head::Broken => Read::Broken("its first line is unreadable".into()),
    }
}

/// Makes names that were added to or removed from a directory last.
pub(crate) fn sync_directory(directory: &Path) -> io::Result<()> {
    if cfg!(windows) {
        // Windows has no such call, and NTFS journals the names itself.
        return Ok(());
    }
    File::open(directory)?.sync_all()
}
