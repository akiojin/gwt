//! The uncommitted work gwt set aside before it removed a worktree
//! (`refs/gwt/rescue/`, Issues #3649 and #8069). Reading only: nothing here
//! removes a saved copy or touches a branch.

use std::{collections::HashMap, path::Path};

use gwt_core::{GwtError, Result};
use serde::{Deserialize, Serialize};

pub(crate) const SAVED_WORK_REFS: &str = "refs/gwt/rescue/";

/// How many changed files are named for one copy.
const NAMED_FILES: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedWork {
    /// The branch whose worktree was removed.
    pub branch: String,
    /// When it was set aside, from the name of the reference (UTC).
    pub saved_at: String,
    pub commit: String,
    /// The commit the worktree was on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub based_on: Option<String>,
    /// Changed files, the first few by name.
    pub files: Vec<String>,
    pub file_count: usize,
    /// Brings the copy back as a branch of its own. It changes no branch that
    /// exists.
    pub restore: String,
}

/// The saved copies of `branch`, or of every branch, newest first, and how
/// many there are in all. Only the first `limit` are read.
pub fn list_saved_work(
    repo_path: &Path,
    branch: Option<&str>,
    limit: usize,
) -> Result<(Vec<SavedWork>, usize)> {
    let refs = git(
        repo_path,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname) %(parent)",
            SAVED_WORK_REFS,
        ],
    )?;
    let mut found = refs
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(' ');
            let name = fields.next()?.strip_prefix(SAVED_WORK_REFS)?;
            let commit = fields.next()?;
            let (of, label) = name.rsplit_once('/')?;
            branch
                .is_none_or(|branch| branch == of)
                .then(|| (label, of, commit, fields.next().filter(|id| !id.is_empty())))
        })
        .collect::<Vec<_>>();
    // The label starts with the time.
    found.sort_by(|left, right| right.cmp(left));
    let total = found.len();
    found.truncate(limit);
    let changed = changed_files(repo_path, found.iter().map(|(_, _, commit, _)| *commit))?;
    let saved = found
        .into_iter()
        .map(|(label, branch, commit, based_on)| {
            let changed = changed.get(commit).map_or("", String::as_str);
            SavedWork {
                branch: branch.to_string(),
                saved_at: saved_at(label),
                commit: commit.to_string(),
                based_on: based_on.map(str::to_string),
                files: changed
                    .lines()
                    .take(NAMED_FILES)
                    .map(str::to_string)
                    .collect(),
                file_count: changed.lines().count(),
                restore: format!("git branch {} {commit}", restored_branch(branch, label)),
            }
        })
        .collect();
    Ok((saved, total))
}

/// The files each commit changed, one a line, from one Git call. What the
/// person set for their own `git log` changes nothing here.
fn changed_files<'a>(
    repo_path: &Path,
    commits: impl Iterator<Item = &'a str>,
) -> Result<HashMap<String, String>> {
    let mut args = vec![
        "-c",
        "core.quotePath=false",
        "-c",
        "log.showRoot=true",
        "log",
        "--no-walk=unsorted",
        "--no-show-signature",
        "--no-renames",
        "--no-relative",
        "--ignore-submodules=none",
        "-O/dev/null",
        "--name-only",
        "--format=%x00%H",
    ];
    let options = args.len();
    args.extend(commits);
    // Without a commit, Git would read the current one.
    if args.len() == options {
        return Ok(HashMap::new());
    }
    args.push("--");
    Ok(git(repo_path, &args)?
        .split('\0')
        .filter_map(|entry| entry.split_once('\n'))
        .map(|(commit, files)| (commit.to_string(), files.trim_matches('\n').to_string()))
        .collect())
}

/// `20261226T101530Z-0123456789ab` as `2026-12-26T10:15:30Z`; another label
/// stays as it is.
fn saved_at(label: &str) -> String {
    let stamp = label.split('-').next().unwrap_or(label);
    let digits = |range: std::ops::Range<usize>| {
        stamp
            .get(range)
            .filter(|part| part.bytes().all(|byte| byte.is_ascii_digit()))
    };
    match (
        digits(0..4),
        digits(4..6),
        digits(6..8),
        digits(9..11),
        digits(11..13),
        digits(13..15),
    ) {
        (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second))
            if stamp.len() == 16 && &stamp[8..9] == "T" && stamp.ends_with('Z') =>
        {
            format!("{year}-{month}-{day}T{hour}:{minute}:{second}Z")
        }
        _ => label.to_string(),
    }
}

/// A new branch name that any shell takes as one plain word.
fn restored_branch(branch: &str, label: &str) -> String {
    let plain: String = format!("{branch}-{label}")
        .chars()
        .map(|ch| match ch {
            '/' | '.' | '_' | '-' => ch,
            ch if ch.is_ascii_alphanumeric() => ch,
            _ => '-',
        })
        .collect();
    format!("recovered/{plain}")
}

fn git(repo_path: &Path, args: &[&str]) -> Result<String> {
    let output = gwt_core::process::run_git_logged(args, Some(repo_path))
        .map_err(|error| GwtError::Git(format!("saved work: {error}")))?;
    if !output.status.success() {
        return Err(GwtError::Git(format!(
            "saved work in {}: {}",
            repo_path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(repo: &Path, args: &[&str]) -> String {
        git(repo, args).unwrap().trim().to_string()
    }

    fn repository() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        run(dir.path(), &["init", "-q", "-b", "develop"]);
        run(dir.path(), &["config", "user.email", "test@example.com"]);
        run(dir.path(), &["config", "user.name", "Test"]);
        run(
            dir.path(),
            &["commit", "-q", "--allow-empty", "-m", "first"],
        );
        dir
    }

    /// Set the listed files aside as `label` of `branch`.
    fn set_aside(repo: &Path, branch: &str, label: &str, files: &[String]) -> String {
        let base = run(repo, &["rev-parse", "HEAD"]);
        for file in files {
            std::fs::write(repo.join(file), label).unwrap();
        }
        run(repo, &["add", "-A"]);
        run(repo, &["commit", "-q", "--allow-empty", "-m", "saved"]);
        let commit = run(repo, &["rev-parse", "HEAD"]);
        run(repo, &["reset", "-q", "--hard", &base]);
        run(
            repo,
            &[
                "update-ref",
                &format!("{SAVED_WORK_REFS}{branch}/{label}"),
                &commit,
            ],
        );
        commit
    }

    #[test]
    fn lists_the_newest_first_and_says_how_to_bring_one_back() {
        let dir = repository();
        let repo = dir.path();
        assert_eq!(list_saved_work(repo, None, 10).unwrap(), (vec![], 0));
        let base = run(repo, &["rev-parse", "HEAD"]);
        let old = set_aside(
            repo,
            "work/issue-1",
            "20261201T000000Z-aaaaaaaaaaaa",
            &["資料.txt".into()],
        );
        let many = (0..25).map(|n| format!("f{n:02}.txt")).collect::<Vec<_>>();
        let new = set_aside(
            repo,
            "work/issue-2$(x)",
            "20261226T101530Z-bbbbbbbbbbbb",
            &many,
        );

        let (all, total) = list_saved_work(repo, None, 10).unwrap();
        assert_eq!(total, 2);
        assert_eq!(all[0].commit, new);
        assert_eq!(all[0].saved_at, "2026-12-26T10:15:30Z");
        assert_eq!((all[0].files.len(), all[0].file_count), (NAMED_FILES, 25));
        assert_eq!(
            all[0].restore,
            format!("git branch recovered/work/issue-2--x--20261226T101530Z-bbbbbbbbbbbb {new}")
        );
        assert_eq!(all[1].branch, "work/issue-1");
        assert_eq!(all[1].files, ["資料.txt"]);
        assert_eq!(all[1].based_on.as_deref(), Some(base.as_str()));

        let (first, total) = list_saved_work(repo, None, 1).unwrap();
        assert_eq!((first.len(), total), (1, 2), "the rest is still counted");
        let (own, total) = list_saved_work(repo, Some("work/issue-1"), 10).unwrap();
        assert_eq!((own[0].commit.as_str(), total), (old.as_str(), 1));
        assert_eq!(list_saved_work(repo, Some("work/issue"), 10).unwrap().1, 0);

        // The printed command works as it stands.
        let command = own[0].restore.split(' ').skip(1).collect::<Vec<_>>();
        run(repo, &command);
        assert_eq!(run(repo, &["rev-parse", command[1]]), old);
        assert_eq!(run(repo, &["rev-parse", "HEAD"]), base);
    }

    #[test]
    fn the_changed_files_do_not_depend_on_the_persons_own_git_settings() {
        let dir = repository();
        let repo = dir.path();
        std::fs::create_dir(repo.join("sub")).unwrap();
        std::fs::write(repo.join("before.txt"), "the same words\n".repeat(20)).unwrap();
        run(repo, &["add", "-A"]);
        run(repo, &["commit", "-q", "-m", "base"]);
        let base = run(repo, &["rev-parse", "HEAD"]);
        run(repo, &["mv", "before.txt", "sub/after.txt"]);
        run(repo, &["commit", "-q", "-m", "saved"]);
        run(repo, &["update-ref", "refs/gwt/rescue/a/3", "HEAD"]);
        run(repo, &["checkout", "-q", "--orphan", "alone"]);
        run(repo, &["commit", "-q", "-m", "saved, without a parent"]);
        run(repo, &["update-ref", "refs/gwt/rescue/a/2", "HEAD"]);
        run(repo, &["commit", "-q", "--allow-empty", "-m", "nothing"]);
        run(repo, &["update-ref", "refs/gwt/rescue/a/1", "HEAD"]);
        for (name, value) in [
            ("diff.renames", "true"),
            ("diff.relative", "true"),
            ("diff.orderFile", "no-such-file"),
            ("log.showRoot", "false"),
            ("log.showSignature", "true"),
        ] {
            run(repo, &["config", name, value]);
        }

        let (saved, _) = list_saved_work(&repo.join("sub"), None, 10).unwrap();
        assert_eq!(saved[0].files, ["before.txt", "sub/after.txt"]);
        assert_eq!(saved[0].based_on.as_deref(), Some(base.as_str()));
        assert_eq!(saved[1].files, ["sub/after.txt"]);
        assert_eq!(saved[1].based_on, None);
        assert_eq!(saved[2].file_count, 0);
    }

    #[test]
    fn a_label_that_is_not_a_time_stays_readable() {
        for label in [
            "",
            "x",
            "20261226",
            "2026122ZT101530Z-a",
            "日本語の名前です-a",
        ] {
            assert_eq!(saved_at(label), label);
        }
    }
}
