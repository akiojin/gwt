//! A folder's entries with their times, asked of macOS in one go.
//!
//! An event store is some 256 folders, and a busy host keeps hundreds of
//! worktrees: asking for each folder on its own was 170,000 questions in a pass
//! that found nothing new. macOS drops changes when many files come at once, as
//! with a new worktree, so such a pass comes after most starts of an agent
//! (`work-history-intake` FR-005g).

use std::{
    ffi::OsString,
    os::unix::ffi::OsStringExt,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// What `symlink_metadata` says of an entry, as far as it is needed here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ListedEntry {
    pub name: OsString,
    pub kind: ListedKind,
    pub modified: SystemTime,
    pub changed: (i64, i64),
    pub device: u64,
    pub inode: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ListedKind {
    File,
    Folder,
    Other,
}

/// The common attributes that are asked for, in the order they are answered in.
const RETURNED_ATTRS: u32 = 0x8000_0000;
const NAME: u32 = 0x0000_0001;
const DEVID: u32 = 0x0000_0002;
const OBJTYPE: u32 = 0x0000_0008;
const MODTIME: u32 = 0x0000_0400;
const CHGTIME: u32 = 0x0000_0800;
const FILEID: u32 = 0x0200_0000;
pub(super) const ASKED: u32 = RETURNED_ATTRS | NAME | DEVID | OBJTYPE | MODTIME | CHGTIME | FILEID;

/// Every entry of `folder`. `None` where macOS or the volume does not answer
/// all of it: then each entry is asked on its own.
#[cfg(target_os = "macos")]
pub(super) fn list(folder: &std::path::Path) -> Option<Vec<ListedEntry>> {
    use std::os::fd::AsRawFd;

    let folder = std::fs::File::open(folder).ok()?;
    let mut asked = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: ASKED,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let mut answer = vec![0_u8; 64 * 1024];
    let mut entries = Vec::new();
    loop {
        // SAFETY: the folder is open for the call, `asked` is a whole
        // `attrlist`, and no more than the length of `answer` is written to it.
        let count = unsafe {
            libc::getattrlistbulk(
                folder.as_raw_fd(),
                (&raw mut asked).cast(),
                answer.as_mut_ptr().cast(),
                answer.len(),
                0,
            )
        };
        match usize::try_from(count).ok()? {
            0 => return Some(entries),
            count => read(&answer, count, &mut entries)?,
        }
    }
}

/// Read `count` entries. Each begins with its length and names what it holds.
pub(super) fn read(answer: &[u8], count: usize, entries: &mut Vec<ListedEntry>) -> Option<()> {
    let mut rest = answer;
    for _ in 0..count {
        let length = usize::try_from(u32::from_ne_bytes(*rest.first_chunk()?)).ok()?;
        let entry = rest.get(..length)?;
        entries.push(read_entry(entry)?);
        rest = &rest[length..];
    }
    Some(())
}

fn read_entry(entry: &[u8]) -> Option<ListedEntry> {
    let mut fields = Fields { entry, at: 4 };
    // What is not returned is not in the answer at all, and all after it would
    // be read from the wrong place.
    let returned = [(); 5].map(|()| fields.u32());
    if returned != [Some(ASKED), Some(0), Some(0), Some(0), Some(0)] {
        return None;
    }
    let name_at = fields.at;
    let (offset, length) = (fields.u32()?, fields.u32()?);
    let name = entry.get(name_at + usize::try_from(offset).ok()?..)?;
    let name = name.get(..usize::try_from(length).ok()?)?;
    let device = fields.i32()? as u64;
    let kind = match fields.u32()? {
        1 => ListedKind::File,
        2 => ListedKind::Folder,
        _ => ListedKind::Other,
    };
    let modified = fields.time()?;
    let changed = fields.time()?;
    Some(ListedEntry {
        name: OsString::from_vec(name.strip_suffix(&[0])?.to_vec()),
        kind,
        modified: UNIX_EPOCH
            + Duration::new(modified.0.try_into().ok()?, modified.1.try_into().ok()?),
        changed,
        device,
        inode: fields.u64()?,
    })
}

struct Fields<'a> {
    entry: &'a [u8],
    at: usize,
}

impl Fields<'_> {
    fn next<const N: usize>(&mut self) -> Option<[u8; N]> {
        let field = *self.entry.get(self.at..)?.first_chunk()?;
        self.at += N;
        Some(field)
    }

    fn u32(&mut self) -> Option<u32> {
        self.next().map(u32::from_ne_bytes)
    }

    fn i32(&mut self) -> Option<i32> {
        self.next().map(i32::from_ne_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.next().map(u64::from_ne_bytes)
    }

    /// Seconds and nanoseconds.
    fn time(&mut self) -> Option<(i64, i64)> {
        let mut part = || self.next().map(i64::from_ne_bytes);
        Some((part()?, part()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answered(name: &str, kind: u32, returned: u32) -> Vec<u8> {
        let mut entry = Vec::new();
        for word in [returned, 0, 0, 0, 0] {
            entry.extend(word.to_ne_bytes());
        }
        // The name follows the fields: 8 + 4 + 4 + 16 + 16 + 8 bytes.
        entry.extend(56_u32.to_ne_bytes());
        entry.extend((name.len() as u32 + 1).to_ne_bytes());
        entry.extend(7_i32.to_ne_bytes());
        entry.extend(kind.to_ne_bytes());
        for part in [100_i64, 5, 200, 6] {
            entry.extend(part.to_ne_bytes());
        }
        entry.extend(42_u64.to_ne_bytes());
        entry.extend(name.as_bytes());
        entry.resize((entry.len() + 1).next_multiple_of(4), 0);
        let length = entry.len() as u32 + 4;
        [length.to_ne_bytes().to_vec(), entry].concat()
    }

    #[test]
    fn every_entry_of_an_answer_is_read() {
        let answer = [
            answered("0a", 2, ASKED),
            answered("a-shard.jsonl", 1, ASKED),
            answered("link", 5, ASKED),
        ]
        .concat();
        let mut entries = Vec::new();
        read(&answer, 3, &mut entries).unwrap();
        let first = ListedEntry {
            name: "0a".into(),
            kind: ListedKind::Folder,
            modified: UNIX_EPOCH + Duration::new(100, 5),
            changed: (200, 6),
            device: 7,
            inode: 42,
        };
        assert_eq!(entries[0], first);
        let names: Vec<_> = entries.iter().map(|entry| entry.name.clone()).collect();
        assert_eq!(names, ["0a", "a-shard.jsonl", "link"]);
        assert_eq!(entries[1].kind, ListedKind::File);
        assert_eq!(entries[2].kind, ListedKind::Other);
    }

    #[test]
    fn an_answer_that_lacks_something_is_none() {
        let whole = answered("0a", 2, ASKED);
        let mut entries = Vec::new();
        assert_eq!(read(&whole[..whole.len() - 1], 1, &mut entries), None);
        assert_eq!(read(&whole, 2, &mut entries), None);
        let lacking = answered("0a", 2, ASKED & !CHGTIME);
        assert_eq!(read(&lacking, 1, &mut entries), None);
        assert_eq!(read(&[0; 64], 1, &mut entries), None);
    }

    #[cfg(target_os = "macos")]
    fn asked_one_by_one(folder: &std::path::Path) -> Vec<ListedEntry> {
        use std::os::unix::fs::MetadataExt;

        let mut entries: Vec<_> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let metadata = std::fs::symlink_metadata(entry.path()).unwrap();
                ListedEntry {
                    name: entry.file_name(),
                    kind: if metadata.is_dir() {
                        ListedKind::Folder
                    } else if metadata.is_file() {
                        ListedKind::File
                    } else {
                        ListedKind::Other
                    },
                    modified: metadata.modified().unwrap(),
                    changed: (metadata.ctime(), metadata.ctime_nsec()),
                    device: metadata.dev(),
                    inode: metadata.ino(),
                }
            })
            .collect();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        entries
    }

    #[cfg(target_os = "macos")]
    fn asked_in_one_go(folder: &std::path::Path) -> Option<Vec<ListedEntry>> {
        let mut entries = list(folder)?;
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Some(entries)
    }

    /// The identity of a folder is kept from one start to the next, and either
    /// way of asking may have written it.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_says_the_same_in_one_go_as_of_each_entry() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let at = |name: &str| temp.path().join(name);
        assert_eq!(asked_in_one_go(temp.path()), Some(Vec::new()));
        // More than one answer holds.
        for number in 0..2000 {
            std::fs::create_dir(at(&format!("a-folder-of-some-length-{number:04}"))).unwrap();
        }
        for name in [
            "日本語 と 空白",
            "は\u{3099}",
            "'\"$*?\\",
            "é.jsonl",
            ".hidden",
        ] {
            std::fs::write(at(name), "{}\n").unwrap();
        }
        std::fs::create_dir(at("full")).unwrap();
        for number in 0..3000 {
            std::fs::write(at("full").join(format!("{number}.jsonl")), "").unwrap();
        }
        std::os::unix::fs::symlink("full", at("link")).unwrap();
        std::os::unix::fs::symlink("nowhere", at("dangling")).unwrap();
        std::fs::create_dir(at("closed")).unwrap();
        std::fs::set_permissions(at("closed"), std::fs::Permissions::from_mode(0o000)).unwrap();
        let old = UNIX_EPOCH + Duration::new(1_000_000_000, 123_456_789);
        std::fs::File::open(at("full"))
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(old))
            .unwrap();

        let listed = asked_in_one_go(temp.path()).expect("the volume answers in one go");
        assert_eq!(listed, asked_one_by_one(temp.path()));
        assert_eq!(listed.len(), 2009);
        assert!(listed.iter().any(|entry| entry.modified == old));
        assert_eq!(list(&at("not-there")), None);
        assert_eq!(list(&at("é.jsonl")), None);
        assert_eq!(list(&at("closed")), None);
        std::fs::set_permissions(at("closed"), std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn what_stays_is_listed_while_others_come_and_go() {
        let temp = tempfile::tempdir().unwrap();
        for number in 0..256 {
            std::fs::create_dir(temp.path().join(format!("{number:02x}"))).unwrap();
        }
        let stays = asked_one_by_one(temp.path());
        let done = std::sync::atomic::AtomicBool::new(false);
        let mut wrong = Vec::new();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    for number in 0..50 {
                        let _ = std::fs::create_dir(temp.path().join(format!("goes-{number}")));
                    }
                    for number in 0..50 {
                        let _ = std::fs::remove_dir(temp.path().join(format!("goes-{number}")));
                    }
                }
            });
            for _ in 0..200 {
                // None is an answer too: each entry is then asked on its own.
                let Some(mut listed) = asked_in_one_go(temp.path()) else {
                    continue;
                };
                listed.retain(|entry| !entry.name.to_string_lossy().starts_with("goes-"));
                if listed != stays {
                    wrong.push(listed.len());
                }
            }
            done.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        assert_eq!(wrong, Vec::<usize>::new(), "of {} entries", stays.len());
    }
}
