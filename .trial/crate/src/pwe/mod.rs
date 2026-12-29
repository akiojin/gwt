use std::{collections::BTreeMap, path::Path};
#[cfg(any(target_os = "macos", all(test, unix)))]
mod folder_listing;
mod incremental;
#[cfg(test)]
mod mine;
fn content_fingerprint(text: &str) -> String { text.to_owned() }
const SHARD_DIR_MEMO_SETTLE: std::time::Duration = std::time::Duration::from_secs(2);
/// Whether the digest buckets of an event store still make up this digest.
fn buckets_stand_as(digest: &str, events_dir: &Path) -> bool {
    let stand = |buckets| shard_buckets_digest(&buckets) == digest;
    // What cannot be said in one go, or is said otherwise, as on exFAT, is asked
    // of each bucket.
    #[cfg(target_os = "macos")]
    if settled_buckets_in_one_go(events_dir).is_some_and(stand) {
        return true;
    }
    settled_buckets(events_dir).is_some_and(stand)
}

/// The digest buckets of an event store, each as it stands. `None` when one of
/// them moved just now, or something is there that a full scan would reject.
fn settled_buckets(events_dir: &Path) -> Option<BTreeMap<String, ShardDirIdentity>> {
    let mut buckets = BTreeMap::new();
    for entry in std::fs::read_dir(events_dir).ok()? {
        let entry = entry.ok()?;
        let kind = entry.file_type().ok()?;
        if kind.is_dir() {
            if !is_work_event_bucket_name(&entry.file_name()) {
                return None;
            }
            let bucket_stamp =
                ShardDirStamp::of(&std::fs::symlink_metadata(entry.path()).ok()?).ok()?;
            if !bucket_stamp.settled {
                return None;
            }
            buckets.insert(
                entry.file_name().to_string_lossy().into_owned(),
                bucket_stamp.identity,
            );
        } else if !kind.is_file() {
            return None;
        }
    }
    Some(buckets)
}

/// [`settled_buckets`] from what macOS says of all entries in one go.
#[cfg(target_os = "macos")]
fn settled_buckets_in_one_go(events_dir: &Path) -> Option<BTreeMap<String, ShardDirIdentity>> {
    use folder_listing::ListedKind;
    let mut buckets = BTreeMap::new();
    for entry in folder_listing::list(events_dir)? {
        match entry.kind {
            ListedKind::Folder if is_work_event_bucket_name(&entry.name) => {
                let identity = ShardDirIdentity {
                    modified: entry.modified,
                    device: entry.device,
                    inode: entry.inode,
                    changed: entry.changed,
                };
                if !stood_still(identity.modified) {
                    return None;
                }
                buckets.insert(entry.name.to_string_lossy().into_owned(), identity);
            }
            ListedKind::File => {}
            ListedKind::Folder | ListedKind::Other => return None,
        }
    }
    Some(buckets)
}

/// Whether a shard directory last moved long enough ago to be memoised.
fn stood_still(modified: std::time::SystemTime) -> bool {
    std::time::SystemTime::now()
        .duration_since(modified)
        .is_ok_and(|age| age >= SHARD_DIR_MEMO_SETTLE)
}

/// A shard directory's mtime, read before the directory is listed, and whether
/// a scan started at that moment may be memoised under it.
#[derive(Clone, Copy)]
struct ShardDirStamp {
    identity: ShardDirIdentity,
    settled: bool,
}

/// The directory must still be the same directory, including after an atomic
/// replacement that preserves the old mtime.
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct ShardDirIdentity {
    modified: std::time::SystemTime,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(unix)]
    changed: (i64, i64),
    #[cfg(not(unix))]
    created: Option<std::time::SystemTime>,
}

impl ShardDirStamp {
    fn of(metadata: &std::fs::Metadata) -> std::io::Result<Self> {
        if !metadata.file_type().is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "work event shard directory was replaced while scanning",
            ));
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let modified = metadata.modified()?;
        Ok(Self {
            identity: ShardDirIdentity {
                modified,
                #[cfg(unix)]
                device: metadata.dev(),
                #[cfg(unix)]
                inode: metadata.ino(),
                #[cfg(unix)]
                changed: (metadata.ctime(), metadata.ctime_nsec()),
                #[cfg(not(unix))]
                created: metadata.created().ok(),
            },
            settled: stood_still(modified),
        })
    }
}

fn shard_buckets_digest(buckets: &BTreeMap<String, ShardDirIdentity>) -> String {
    content_fingerprint(
        &buckets
            .iter()
            .map(|(name, identity)| {
                format!(
                    "{name}\0{}",
                    serde_json::to_string(identity).unwrap_or_default()
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

fn is_work_event_bucket_name(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        name.len() == 2
            && name
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}
