//! Conditional REST list reads (SPEC #4093 FR-003).
//!
//! GitHub answers `304 Not Modified` to a GET that names the ETag of an
//! unchanged response, and does not charge that answer to the hourly budget.
//! The last response of each page is kept under `~/.gwt/cache`, so a read whose
//! page did not change costs nothing and returns the same body.

use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use serde::{Deserialize, Serialize};

use crate::{github_budget::BudgetLedger, timestamp::UtcTimestamp};

/// A page nobody received again for this long is dropped at the next write.
const RETENTION: Duration = Duration::from_secs(7 * 24 * 3600);
/// Pages kept at most. The oldest go first.
const MAX_PAGES: usize = 200;
const HEADER: &str = "If-None-Match: ";

/// What one `gh` run answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GhReply {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Serialize, Deserialize)]
struct StoredPage {
    /// The full identity; the file name is only its hash.
    key: String,
    etag: String,
    stdout: String,
}

/// Where the pages of this machine's home are kept.
pub fn store_dir() -> PathBuf {
    crate::paths::gwt_cache_dir().join("rest-conditional")
}

/// Whether `args` ask GitHub to answer only when the response changed. Such a
/// call is charged when the changed response arrives, not when it starts.
pub fn is_conditional<S: AsRef<str>>(args: &[S]) -> bool {
    args.iter().any(|arg| arg.as_ref().starts_with(HEADER))
}

/// Read the REST list page `path` with `gh api <path> --include`.
///
/// `scope` separates pages whose path does not name the repository, such as
/// `repos/{owner}/{repo}/...`. `run` runs `gh` with the arguments it is given.
/// The reply is always a full page: a `304` is replaced with the kept response.
/// A failure is returned as it is and never hidden by a kept page.
pub fn read_if_changed<E>(
    store: &Path,
    scope: &str,
    path: &str,
    run: impl FnOnce(&[&str]) -> Result<GhReply, E>,
) -> Result<GhReply, E> {
    let key = format!("{scope}\n{path}");
    let file = store.join(file_name(&key));
    let kept = std::fs::read(&file)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<StoredPage>(&bytes).ok())
        .filter(|page| page.key == key && !page.etag.is_empty());
    let header = kept.as_ref().map(|page| format!("{HEADER}{}", page.etag));
    let mut args = vec!["api", path, "--include"];
    if let Some(header) = &header {
        args.extend(["-H", header.as_str()]);
    }
    let reply = run(&args)?;
    // `gh api` reports a 304 as a failed run, with the headers on stdout.
    if status(&reply.stdout) == Some(304) {
        if let Some(page) = kept {
            return Ok(GhReply {
                success: true,
                stdout: page.stdout,
                stderr: String::new(),
            });
        }
        return Ok(reply);
    }
    if kept.is_some() {
        BudgetLedger::global().record_changed_response(&args, UtcTimestamp::now());
    }
    if reply.success && status(&reply.stdout) == Some(200) {
        if let Some(etag) = response_header(&reply.stdout, "etag") {
            keep(
                store,
                &file,
                &StoredPage {
                    key,
                    etag: etag.to_string(),
                    stdout: reply.stdout.clone(),
                },
            );
        }
    }
    Ok(reply)
}

/// The body of a `gh api --include` response, or the text itself when it has
/// no headers.
pub fn response_body(stdout: &str) -> &str {
    split(stdout).map_or(stdout, |(_, body)| body)
}

fn split(stdout: &str) -> Option<(&str, &str)> {
    stdout
        .starts_with("HTTP/")
        .then(|| {
            stdout
                .split_once("\n\r\n")
                .or_else(|| stdout.split_once("\n\n"))
        })
        .flatten()
}

fn status(stdout: &str) -> Option<u16> {
    let line = stdout.lines().next()?;
    line.starts_with("HTTP/")
        .then(|| line.split_whitespace().nth(1)?.parse().ok())
        .flatten()
}

fn response_header<'a>(stdout: &'a str, name: &str) -> Option<&'a str> {
    let (headers, _) = split(stdout)?;
    headers.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        let value = value.trim();
        (key.trim().eq_ignore_ascii_case(name) && !value.is_empty()).then_some(value)
    })
}

fn file_name(key: &str) -> String {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    format!("{:016x}.json", hasher.finish())
}

/// Bookkeeping must never fail the read: a page that cannot be kept only means
/// that the next read is charged.
fn keep(store: &Path, file: &Path, page: &StoredPage) {
    let Ok(bytes) = serde_json::to_vec(page) else {
        return;
    };
    if std::fs::create_dir_all(store).is_err()
        || crate::atomic_file::write_atomic(file, &bytes).is_err()
    {
        return;
    }
    drop_old_pages(store, SystemTime::now());
}

fn drop_old_pages(store: &Path, now: SystemTime) {
    let Ok(entries) = std::fs::read_dir(store) else {
        return;
    };
    let mut pages: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|entry| {
            // Only the names this module writes; anything else stays.
            entry.file_name().to_str().is_some_and(|name| {
                name.strip_suffix(".json").is_some_and(|stem| {
                    stem.len() == 16 && stem.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
            })
        })
        .filter_map(|entry| {
            let metadata = entry.metadata().ok().filter(std::fs::Metadata::is_file)?;
            Some((metadata.modified().ok()?, entry.path()))
        })
        .collect();
    pages.sort();
    let surplus = pages.len().saturating_sub(MAX_PAGES);
    for (index, (modified, path)) in pages.into_iter().enumerate() {
        let expired = now
            .duration_since(modified)
            .is_ok_and(|age| age >= RETENTION);
        if index < surplus || expired {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::ScopedGwtHome;

    const PAGE: &str =
        "HTTP/2.0 200 OK\r\nEtag: W/\"one\"\r\nLink: <p2>; rel=\"next\"\r\n\r\n[{\"number\":1}]";

    fn ok(stdout: &str) -> Result<GhReply, String> {
        Ok(GhReply {
            success: true,
            stdout: stdout.into(),
            stderr: String::new(),
        })
    }

    fn not_modified() -> Result<GhReply, String> {
        Ok(GhReply {
            success: false,
            stdout: "HTTP/2.0 304 Not Modified\r\nEtag: \"one\"\r\n\r\n".into(),
            stderr: "gh: HTTP 304".into(),
        })
    }

    #[test]
    fn an_unchanged_page_is_answered_from_the_kept_response() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let store = home.path().join("pages");
        let first = read_if_changed(&store, "/repo", "repos/o/r/issues", |args| {
            assert_eq!(args, ["api", "repos/o/r/issues", "--include"]);
            ok(PAGE)
        })
        .unwrap();
        let second = read_if_changed(&store, "/repo", "repos/o/r/issues", |args| {
            assert_eq!(&args[3..], ["-H", "If-None-Match: W/\"one\""]);
            assert!(is_conditional(args));
            not_modified()
        })
        .unwrap();
        // The next-page link is part of the kept response.
        assert_eq!(second, first);
        assert_eq!(response_body(&second.stdout), "[{\"number\":1}]");

        // Another repository with the same placeholder path has its own page.
        read_if_changed(&store, "/other", "repos/o/r/issues", |args| {
            assert!(!is_conditional(args));
            ok("[]")
        })
        .unwrap();
    }

    #[test]
    fn a_changed_page_replaces_the_kept_one_and_is_charged_once() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let store = home.path().join("pages");
        let ledger = BudgetLedger::global();
        let run = |answer: Result<GhReply, String>| {
            read_if_changed(&store, "", "repos/o/r/pulls", |args| {
                ledger.record_gh_spawn(args, "test", UtcTimestamp::now());
                answer
            })
            .unwrap()
        };
        let spent = || {
            let now = UtcTimestamp::now();
            let usage = ledger.snapshot(now).local["core"].clone();
            (usage.calls_last_hour, usage.points_last_hour)
        };
        run(ok(PAGE));
        assert_eq!(spent(), (1, 1));
        run(not_modified());
        assert_eq!(spent(), (2, 1), "a 304 is a call that costs nothing");
        let changed = PAGE.replace("one", "two").replace(":1}", ":2}");
        assert_eq!(run(ok(&changed)).stdout, changed);
        assert_eq!(spent(), (3, 2));
        read_if_changed(&store, "", "repos/o/r/pulls", |args| {
            assert_eq!(args[4], "If-None-Match: W/\"two\"");
            not_modified()
        })
        .unwrap();
    }

    #[test]
    fn a_failure_is_never_hidden_by_the_kept_page() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let store = home.path().join("pages");
        read_if_changed(&store, "", "p", |_| ok(PAGE)).unwrap();
        let failed = GhReply {
            success: false,
            stdout: "HTTP/2.0 502 Bad Gateway\r\n\r\n".into(),
            stderr: "gh: HTTP 502".into(),
        };
        let reply = read_if_changed(&store, "", "p", |_| Ok::<_, String>(failed.clone())).unwrap();
        assert_eq!(reply, failed);
        assert!(read_if_changed(&store, "", "p", |_| Err::<GhReply, _>("offline")).is_err());
        // The good page is still there for the next read.
        assert_eq!(
            read_if_changed(&store, "", "p", |_| not_modified())
                .unwrap()
                .stdout,
            PAGE
        );
    }

    #[test]
    fn old_and_surplus_pages_are_dropped_and_other_files_stay() {
        let dir = tempfile::tempdir().unwrap();
        for index in 0..MAX_PAGES + 3 {
            std::fs::write(dir.path().join(format!("{index:016x}.json")), "{}").unwrap();
        }
        std::fs::write(dir.path().join("notes.json"), "mine").unwrap();
        drop_old_pages(dir.path(), SystemTime::now());
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            MAX_PAGES + 1
        );
        drop_old_pages(dir.path(), SystemTime::now() + RETENTION * 2);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        assert!(dir.path().join("notes.json").exists());
    }
}
