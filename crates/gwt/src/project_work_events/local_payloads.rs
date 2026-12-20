//! Disposable inputs for replacing a group in an otherwise current projection.
//! A local group signature binds the *ordered* source keys, each source's
//! metadata, its execution container and the fold version. Only a complete
//! group can supply payloads. The canonical sources always win on a mismatch.

use super::{LocalGroupScan, Path, Sha256};
use sha2::Digest;
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

const MAGIC: &[u8] = b"gwt-local-work-events-v1\0";

#[derive(serde::Serialize, serde::Deserialize)]
struct Group {
    snapshot: String,
    identity: [u8; 32],
    payloads: Vec<u32>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct File<Groups, Payloads> {
    groups: Groups,
    payloads: Payloads,
}

#[derive(Default)]
pub(super) struct LocalPayloads {
    groups: BTreeMap<String, Group>,
    payloads: Vec<Arc<str>>,
}

impl LocalPayloads {
    pub(super) fn load(path: &Path) -> Option<Self> {
        let bytes = std::fs::read(path).ok()?;
        let contents = bytes.strip_prefix(MAGIC)?;
        let (checksum, body) = contents.split_at_checked(32)?;
        if Sha256::digest(body).as_slice() != checksum {
            return None;
        }
        let file: File<BTreeMap<String, Group>, Vec<String>> = serde_json::from_slice(body).ok()?;
        let payloads = file.payloads.into_iter().map(Arc::from).collect::<Vec<_>>();
        // A damaged group may never masquerade as an empty or partial group.
        if file.groups.values().any(|group| {
            group
                .payloads
                .iter()
                .any(|id| *id as usize >= payloads.len())
        }) {
            return None;
        }
        Some(Self {
            groups: file.groups,
            payloads,
        })
    }

    pub(super) fn has_group(&self, group: &LocalGroupScan) -> bool {
        self.group_snapshot(&group.name) == Some((group.snapshot.as_str(), group.sources.len()))
    }

    pub(super) fn group_snapshot(&self, name: &str) -> Option<(&str, usize)> {
        self.groups
            .get(name)
            .map(|group| (group.snapshot.as_str(), group.payloads.len()))
    }

    /// The file-identity digest and ordered payloads recorded for `name`
    /// while its snapshot was `snapshot`.
    pub(super) fn recorded<'a>(
        &'a self,
        name: &str,
        snapshot: &str,
    ) -> Option<(&'a [u8; 32], impl Iterator<Item = Arc<str>> + 'a)> {
        let stored = self.groups.get(name)?;
        (stored.snapshot == snapshot).then(|| {
            (
                &stored.identity,
                stored
                    .payloads
                    .iter()
                    .map(|id| Arc::clone(&self.payloads[*id as usize])),
            )
        })
    }

    pub(super) fn matching<'a>(
        &'a self,
        group: &LocalGroupScan,
        identity: &[u8; 32],
    ) -> Option<impl Iterator<Item = Arc<str>> + 'a> {
        let stored = self.groups.get(&group.name)?;
        (stored.identity == *identity && self.has_group(group)).then(|| {
            stored
                .payloads
                .iter()
                .map(|id| Arc::clone(&self.payloads[*id as usize]))
        })
    }
}

#[derive(Default)]
pub(super) struct LocalPayloadBuilder {
    table: LocalPayloads,
    // Most worktrees already share the same allocations. Compare bytes only
    // once per distinct allocation, including when a fresh read and an old
    // corpus supply the same payload through different Arcs.
    ordinal_by_ptr: HashMap<*const u8, (Arc<str>, u32)>,
    ordinal_by_bytes: HashMap<Arc<str>, u32>,
}

impl LocalPayloadBuilder {
    pub(super) fn ordinal(&mut self, content: &Arc<str>) -> Option<u32> {
        let ptr = Arc::as_ptr(content).cast::<u8>();
        if let Some((_, id)) = self.ordinal_by_ptr.get(&ptr) {
            return Some(*id);
        }
        let id = match self.ordinal_by_bytes.get(content) {
            Some(&id) => id,
            None => {
                let id = u32::try_from(self.table.payloads.len()).ok()?;
                self.table.payloads.push(Arc::clone(content));
                self.ordinal_by_bytes.insert(Arc::clone(content), id);
                id
            }
        };
        self.ordinal_by_ptr.insert(ptr, (Arc::clone(content), id));
        Some(id)
    }

    pub(super) fn record(
        &mut self,
        name: String,
        snapshot: String,
        identity: [u8; 32],
        payloads: Vec<u32>,
    ) {
        self.table.groups.insert(
            name,
            Group {
                snapshot,
                identity,
                payloads,
            },
        );
    }

    pub(super) fn save(self, path: &Path) {
        if self.table.groups.is_empty() {
            return;
        }
        let payloads = self
            .table
            .payloads
            .iter()
            .map(AsRef::as_ref)
            .collect::<Vec<&str>>();
        let mut bytes = Vec::from(MAGIC);
        let offset = bytes.len();
        bytes.resize(offset + 32, 0);
        if serde_json::to_writer(
            &mut bytes,
            &File {
                groups: &self.table.groups,
                payloads,
            },
        )
        .is_err()
        {
            return;
        }
        let digest = Sha256::digest(&bytes[offset + 32..]);
        bytes[offset..offset + 32].copy_from_slice(&digest);
        if let Err(error) = gwt_core::atomic_file::write_atomic(path, &bytes) {
            tracing::debug!(%error, path=%path.display(), "work event payload cache write failed");
        }
    }
}

/// Bind each ordinal to the real file that supplied its bytes. Directory stamps
/// alone cannot observe a write to an existing inode. The per-file vector is
/// temporary and bounded to one group; only its ordered digest is persisted.
pub(super) struct FileIdentities {
    pub(super) files: Vec<[u8; 32]>,
    pub(super) digest: [u8; 32],
}

impl FileIdentities {
    pub(super) fn capture(group: &LocalGroupScan) -> Option<Self> {
        let mut files = Vec::with_capacity(group.sources.len());
        let mut sum = Sha256::new();
        for (source, _) in &group.sources {
            let identity = file_identity(&std::fs::symlink_metadata(&source.events_path).ok()?)?;
            sum.update(identity);
            files.push(identity);
        }
        Some(Self {
            files,
            digest: sum.finalize().into(),
        })
    }
}

#[cfg(unix)]
pub(super) fn file_identity(metadata: &std::fs::Metadata) -> Option<[u8; 32]> {
    use std::os::unix::fs::MetadataExt;
    // A zero inode or coarse change timestamp cannot distinguish replacement
    // or a same-length in-place rewrite reliably.
    if !metadata.is_file() || metadata.ino() == 0 || metadata.ctime_nsec() == 0 {
        return None;
    }
    let mut hash = Sha256::new();
    for field in [
        metadata.dev(),
        metadata.ino(),
        metadata.ctime() as u64,
        metadata.ctime_nsec() as u64,
        metadata.mtime() as u64,
        metadata.mtime_nsec() as u64,
        metadata.len(),
    ] {
        hash.update(field.to_le_bytes());
    }
    Some(hash.finalize().into())
}

#[cfg(not(unix))]
pub(super) fn file_identity(_metadata: &std::fs::Metadata) -> Option<[u8; 32]> {
    None
}

/// The final path observation falls after a discovery read and before a final
/// fallback read. Take the other observation from the open descriptor so a
/// matching pair binds the bytes to one unchanged regular file.
pub(super) enum IdentityObservation {
    BeforeRead,
    AfterRead,
}

pub(super) fn read_bytes(
    path: &Path,
    observation: Option<IdentityObservation>,
) -> std::io::Result<(Vec<u8>, Option<[u8; 32]>)> {
    use std::io::Read;
    let Some(observation) = observation.filter(|_| cfg!(unix)) else {
        return std::fs::read(path).map(|bytes| (bytes, None));
    };
    let mut file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    let metadata = match observation {
        IdentityObservation::BeforeRead => {
            let metadata = file.metadata()?;
            file.read_to_end(&mut bytes)?;
            metadata
        }
        IdentityObservation::AfterRead => {
            file.read_to_end(&mut bytes)?;
            file.metadata()?
        }
    };
    Ok((bytes, file_identity(&metadata)))
}
