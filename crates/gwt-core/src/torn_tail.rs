//! The last line of a JSON Lines record that a killed writer left without its
//! newline.
//!
//! Its request was never answered, so nothing was promised about it: readers
//! go on without it, and the next writer moves its bytes to a file beside the
//! record before appending. A line that only misses its newline is kept.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// The end of the record a reader can use, and the unfinished bytes after it.
/// The caller holds the record's lock.
pub(crate) fn find(file: &mut File) -> io::Result<(u64, Option<Vec<u8>>)> {
    const CHUNK: u64 = 64 * 1024;
    let len = file.seek(SeekFrom::End(0))?;
    let mut tail = Vec::new();
    let mut start = len;
    while start > 0 {
        let from = start.saturating_sub(CHUNK);
        let mut chunk = vec![0; (start - from) as usize];
        file.seek(SeekFrom::Start(from))?;
        file.read_exact(&mut chunk)?;
        if let Some(newline) = chunk.iter().rposition(|byte| *byte == b'\n') {
            chunk.drain(..=newline);
            start = from + newline as u64 + 1;
            chunk.append(&mut tail);
            tail = chunk;
            break;
        }
        chunk.append(&mut tail);
        tail = chunk;
        start = from;
    }
    if tail.is_empty() || serde_json::from_slice::<serde::de::IgnoredAny>(&tail).is_ok() {
        return Ok((len, None));
    }
    Ok((start, Some(tail)))
}

/// Make the record ready for the next line. The caller holds its exclusive lock.
pub(crate) fn settle(file: &mut File, path: &Path) -> io::Result<()> {
    let (complete, torn) = find(file)?;
    let Some(mut torn) = torn else {
        if complete > 0 {
            let mut last = [0];
            file.seek(SeekFrom::Start(complete - 1))?;
            file.read_exact(&mut last)?;
            if last != *b"\n" {
                file.write_all(b"\n")?;
                file.sync_all()?;
            }
        }
        return Ok(());
    };
    let aside = aside_path(path);
    torn.push(b'\n');
    let mut kept = OpenOptions::new().create(true).append(true).open(&aside)?;
    kept.write_all(&torn)?;
    kept.sync_all()?;
    sync_parent(&aside)?;
    tracing::warn!(
        path = %path.display(),
        bytes = torn.len() - 1,
        aside = %aside.display(),
        "an unfinished last line was moved out of the record"
    );
    file.set_len(complete)?;
    file.sync_all()
}

/// A new file is only sure to be there after a power loss once its folder is
/// on disk, and the bytes leave the record right after this.
#[cfg(unix)]
pub(crate) fn sync_parent(path: &Path) -> io::Result<()> {
    File::open(path.parent().expect("a record has a parent"))?.sync_all()
}

#[cfg(not(unix))]
pub(crate) fn sync_parent(_path: &Path) -> io::Result<()> {
    Ok(())
}

fn aside_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".unfinished");
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unfinished_last_line_leaves_the_record() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("record.jsonl");
        let long = format!("{{\"text\":\"{}", "x".repeat(200_000));
        for (tail, after, aside) in [
            ("", "{}\n{\"a\":1}\n", None),
            ("{\"b\":2}", "{}\n{\"a\":1}\n{\"b\":2}\n", None),
            ("{\"b\":", "{}\n{\"a\":1}\n", Some("{\"b\":\n")),
            (long.as_str(), "{}\n{\"a\":1}\n", Some(long.as_str())),
        ] {
            let _ = std::fs::remove_file(aside_path(&path));
            std::fs::write(&path, format!("{{}}\n{{\"a\":1}}\n{tail}")).unwrap();
            let mut file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap();
            settle(&mut file, &path).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), after);
            assert_eq!(
                std::fs::read_to_string(aside_path(&path))
                    .ok()
                    .map(|kept| kept.trim_end().to_string()),
                aside.map(|kept| kept.trim_end().to_string())
            );
        }
        // A record that holds nothing but an unfinished line becomes empty.
        std::fs::write(&path, "{").unwrap();
        let mut file = File::options().read(true).write(true).open(&path).unwrap();
        assert_eq!(find(&mut file).unwrap(), (0, Some(b"{".to_vec())));
        settle(&mut file, &path).unwrap();
        assert!(std::fs::read(&path).unwrap().is_empty());
    }
}
