//! Whose turn it is among the accounts of one tool (launch-resolver FR-031).
//!
//! New work of a tool takes the account after the one the last work took, on
//! this whole computer. One small file keeps that account for each tool.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;

/// The account the last new work of each tool took.
type Turns = BTreeMap<String, String>;

fn path() -> PathBuf {
    crate::execution_environments::path().with_file_name("account-turns.json")
}

fn read() -> io::Result<Turns> {
    match std::fs::read(path()) {
        Ok(content) => serde_json::from_slice(&content).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Turns::new()),
        Err(error) => Err(error),
    }
}

/// Choose an account of `tool` with `pick`, which is told whose turn was last,
/// and keep it as the last one. Work that starts at the same moment waits for
/// the answer, so that each takes its own. Without the file the work starts
/// all the same, on the account that comes first.
pub(crate) fn take<T>(tool: &str, pick: impl Fn(Option<&str>) -> (String, T)) -> (String, T) {
    let taken = || -> io::Result<(String, T)> {
        let path = path();
        let lock = path.with_extension("lock");
        gwt_config::home::assert_test_path(&path);
        std::fs::create_dir_all(path.parent().expect("machine state parent"))?;
        let _lock = gwt_core::operation_deadline::NamedFileLock::acquire(&lock, "account turns")?;
        // A file that cannot be read says nothing about whose turn it is.
        let mut turns = read().unwrap_or_default();
        let picked = pick(turns.get(tool).map(String::as_str));
        if turns.get(tool) != Some(&picked.0) {
            turns.insert(tool.to_owned(), picked.0.clone());
            gwt_core::atomic_file::write_atomic(&path, &serde_json::to_vec_pretty(&turns)?)?;
        }
        Ok(picked)
    };
    taken().unwrap_or_else(|error| {
        tracing::warn!(%error, tool, "whose turn it is among the accounts could not be kept");
        pick(None)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_start_is_told_the_account_of_the_one_before_it() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let next = |tool: &str| {
            take(tool, |last| {
                (if last == Some("a") { "b" } else { "a" }.to_string(), ())
            })
            .0
        };
        assert_eq!(
            [next("codex"), next("codex"), next("codex")],
            ["a", "b", "a"]
        );
        assert_eq!(next("claude"), "a", "another tool has turns of its own");
        std::fs::write(path(), "{ cut short").unwrap();
        assert_eq!([next("codex"), next("codex")], ["a", "b"]);
    }
}
