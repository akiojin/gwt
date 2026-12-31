//! Where each Work's rows are in the machine-local close log.
//!
//! The log only grows, and it reaches hundreds of megabytes. A pass reads the
//! rows appended since the last one and the blocks that hold rows of the
//! Works it folds again.

use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    fs,
    io::{Read, Seek, SeekFrom},
    ops::Range,
    path::Path,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    error::{GwtError, Result, WorkspaceStateLoadError},
    workspace_projection::WorkEvent,
};

const ROWS_PER_BLOCK: usize = 128;
/// Bytes before the indexed end that must still be the ones indexed.
const ANCHOR_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct LocalLogIndex {
    /// End of the last complete row the index covers.
    len: u64,
    /// SHA-256 of the bytes just before `len`.
    anchor: String,
    /// Rows before this offset were offered to a published fold.
    folded: u64,
    works: Vec<String>,
    blocks: Vec<Block>,
    /// Size of the file `refresh` last saw, a torn tail included.
    #[serde(skip)]
    file_len: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Block {
    end: u64,
    rows: usize,
    works: Vec<u32>,
}

#[derive(Deserialize)]
struct RowKey<'a> {
    #[serde(borrow)]
    work_item_id: Cow<'a, str>,
}

fn io_error(path: &Path, error: std::io::Error) -> GwtError {
    WorkspaceStateLoadError::io(path, error).into()
}

fn read_range(path: &Path, file: &mut fs::File, range: Range<u64>) -> Result<Vec<u8>> {
    let mut bytes = vec![0; (range.end - range.start) as usize];
    file.seek(SeekFrom::Start(range.start))
        .and_then(|_| file.read_exact(&mut bytes))
        .map_err(|error| io_error(path, error))?;
    Ok(bytes)
}

fn decode_rows(bytes: &[u8], mut row: impl FnMut(WorkEvent)) -> Result<()> {
    for line in bytes.split(|byte| *byte == b'\n') {
        if line.trim_ascii().is_empty() {
            continue;
        }
        row(serde_json::from_slice(line).map_err(|error| {
            GwtError::Other(format!("machine-local close event json: {error}"))
        })?);
    }
    Ok(())
}

impl LocalLogIndex {
    /// Bring the index up to the log's current end. Every row is decoded
    /// strictly once, so a damaged row stops the pass instead of vanishing.
    pub(super) fn refresh(&mut self, path: &Path) -> Result<()> {
        let mut file = match fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                *self = Self::default();
                return Ok(());
            }
            Err(error) => return Err(io_error(path, error)),
        };
        let size = file
            .metadata()
            .map_err(|error| io_error(path, error))?
            .len();
        if size < self.len || self.anchor_of(path, &mut file, self.len)? != self.anchor {
            // Not an append: what was folded says nothing about this log.
            *self = Self::default();
        }
        self.file_len = size;
        if size == self.len {
            return Ok(());
        }
        let tail = read_range(path, &mut file, self.len..size)?;
        let complete = tail
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |end| end + 1);
        if complete == 0 {
            return Ok(());
        }
        let mut ids = self
            .works
            .iter()
            .enumerate()
            .map(|(id, work)| (work.clone(), id as u32))
            .collect::<HashMap<_, _>>();
        let mut end = self.len;
        for line in tail[..complete].split_inclusive(|byte| *byte == b'\n') {
            end += line.len() as u64;
            if self
                .blocks
                .last()
                .is_none_or(|block| block.rows == ROWS_PER_BLOCK)
            {
                self.blocks.push(Block {
                    end,
                    rows: 0,
                    works: Vec::new(),
                });
            }
            let block = self.blocks.last_mut().expect("pushed above");
            block.end = end;
            block.rows += 1;
            let row = line.trim_ascii();
            if row.is_empty() {
                continue;
            }
            let event: WorkEvent = serde_json::from_slice(row).map_err(|error| {
                GwtError::Other(format!("machine-local close event json: {error}"))
            })?;
            let id = *ids.entry(event.work_item_id).or_insert_with_key(|work| {
                self.works.push(work.clone());
                self.works.len() as u32 - 1
            });
            if !block.works.contains(&id) {
                block.works.push(id);
            }
        }
        self.len += complete as u64;
        self.anchor = self.anchor_of(path, &mut file, self.len)?;
        Ok(())
    }

    fn anchor_of(&self, path: &Path, file: &mut fs::File, end: u64) -> Result<String> {
        if end == 0 {
            return Ok(String::new());
        }
        let bytes = read_range(path, file, end.saturating_sub(ANCHOR_BYTES)..end)?;
        Ok(format!("{:x}", Sha256::digest(bytes)))
    }

    /// Bytes of the log a fold of this index accounts for.
    pub(super) fn covered(&self) -> u64 {
        self.len
    }

    pub(super) fn file_len(&self) -> u64 {
        self.file_len
    }

    pub(super) fn works(&self) -> impl Iterator<Item = &str> {
        self.works.iter().map(String::as_str)
    }

    pub(super) fn has_unfolded_rows(&self) -> bool {
        self.folded < self.len
    }

    pub(super) fn mark_folded(&mut self) {
        self.folded = self.len;
    }

    /// The rows no published fold was offered.
    pub(super) fn unfolded_rows(&self, path: &Path) -> Result<Vec<WorkEvent>> {
        let mut rows = Vec::new();
        if self.has_unfolded_rows() {
            let mut file = fs::File::open(path).map_err(|error| io_error(path, error))?;
            let bytes = read_range(path, &mut file, self.folded..self.len)?;
            decode_rows(&bytes, |event| rows.push(event))?;
        }
        Ok(rows)
    }

    /// Every row of `works`, in log order.
    pub(super) fn rows_of(&self, path: &Path, works: &HashSet<String>) -> Result<Vec<WorkEvent>> {
        let wanted = self
            .works
            .iter()
            .enumerate()
            .filter(|(_, work)| works.contains(work.as_str()))
            .map(|(id, _)| id as u32)
            .collect::<HashSet<_>>();
        let mut rows = Vec::new();
        if wanted.is_empty() {
            return Ok(rows);
        }
        let mut file = fs::File::open(path).map_err(|error| io_error(path, error))?;
        let mut start = 0;
        for block in &self.blocks {
            if block.works.iter().any(|work| wanted.contains(work)) {
                let bytes = read_range(path, &mut file, start..block.end)?;
                for line in bytes.split(|byte| *byte == b'\n') {
                    if line.trim_ascii().is_empty() {
                        continue;
                    }
                    let named = std::str::from_utf8(line)
                        .ok()
                        .and_then(|line| serde_json::from_str::<RowKey<'_>>(line).ok())
                        .is_none_or(|key| works.contains(key.work_item_id.as_ref()));
                    if named {
                        decode_rows(line, |event| {
                            if works.contains(&event.work_item_id) {
                                rows.push(event);
                            }
                        })?;
                    }
                }
            }
            start = block.end;
        }
        Ok(rows)
    }
}
