//! The uncommitted work gwt set aside before it removed a worktree
//! (`refs/gwt/rescue/`, Issues #3649 and #8069). Only [`clear_copy`] changes
//! something, and nothing here touches a branch.

use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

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
    let commits = found.iter().map(|found| found.2).collect::<Vec<_>>();
    let changed = changed_files(repo_path, &commits)?;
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

/// Paths or commits given to one `git log`: many of them would not fit one
/// command line.
const NAMES_PER_READ: usize = 100;

/// Why the copy `commit` has to stay, or `None` when nothing in it is only
/// there: the commit it stands on is in `base`, and the history of `base` holds
/// each changed file with exactly this content. Reads only.
///
/// `base` is a full reference (`refs/remotes/origin/develop`). Whatever cannot
/// be found counts as only there. A file that was saved in one state and merged
/// in another is such a case.
pub fn why_copy_stays(repo_path: &Path, commit: &str, base: &str) -> Result<Option<String>> {
    let named = git(
        repo_path,
        &[
            "for-each-ref",
            "--format=%(objectname) %(objecttype) %(parent)",
            SAVED_WORK_REFS,
        ],
    )?;
    let Some((kind, parents)) = named.lines().find_map(|line| {
        let (id, rest) = line.split_once(' ')?;
        (id == commit).then(|| rest.split_once(' ')).flatten()
    }) else {
        return Ok(Some("It is no longer there".to_string()));
    };
    if kind != "commit" {
        return Ok(Some("gwt did not save this and can't judge it".to_string()));
    }
    for parent in parents.split(' ').filter(|id| !id.is_empty()) {
        if !is_ancestor(repo_path, parent, base)? {
            return Ok(Some(format!(
                "Holds commits that are not in {}",
                base.strip_prefix("refs/remotes/").unwrap_or(base)
            )));
        }
    }
    let changed = raw_changes(&git(
        repo_path,
        &[
            "-c",
            "core.quotePath=false",
            "diff-tree",
            "-r",
            "--root",
            "-m",
            "--raw",
            "-z",
            "--no-abbrev",
            "--no-renames",
            "--no-relative",
            "--no-commit-id",
            "--ignore-submodules=none",
            "-O/dev/null",
            commit,
        ],
    )?)?;
    if changed.is_empty() {
        return Ok(Some(
            "No changed file is in it, so gwt can't tell what was there".to_string(),
        ));
    }
    let mut only_here = Vec::new();
    for part in changed.chunks(NAMES_PER_READ) {
        let mut args = vec![
            "--literal-pathspecs",
            "-c",
            "core.quotePath=false",
            "-c",
            "log.showRoot=true",
            "-c",
            "log.follow=false",
            "log",
            "--no-show-signature",
            "--format=",
            "--raw",
            "-z",
            "--no-abbrev",
            "--no-renames",
            "--no-relative",
            "--ignore-submodules=none",
            "-O/dev/null",
            base,
            "--",
        ];
        args.extend(part.iter().map(|change| change.path.as_str()));
        let merged: HashSet<Change> = raw_changes(&git(repo_path, &args)?)?.into_iter().collect();
        only_here.extend(part.iter().filter(|change| !merged.contains(change)));
    }
    if only_here.is_empty() {
        return Ok(None);
    }
    let shown = only_here
        .iter()
        .take(3)
        .map(|change| change.path.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    Ok(Some(match only_here.len() {
        count @ 0..=3 => format!(
            "{} only here: {shown}",
            if count == 1 {
                "1 change is"
            } else {
                "Changes are"
            }
        ),
        count => format!(
            "{count} changes are only here: {shown} (+{} more)",
            count - 3
        ),
    }))
}

/// Let go of the copy `commit`, or say why it stays. It is judged here once
/// more, whatever was found earlier, and only a reference that still names this
/// commit goes. `write_down` runs before that, and the copy stays if it fails.
pub fn clear_copy(
    repo_path: &Path,
    commit: &str,
    base: &str,
    write_down: impl FnOnce() -> std::io::Result<()>,
) -> Result<Option<String>> {
    if let Some(reason) = why_copy_stays(repo_path, commit, base)? {
        return Ok(Some(reason));
    }
    if let Err(error) = write_down() {
        return Ok(Some(format!("It could not be written down first: {error}")));
    }
    let named = git(
        repo_path,
        &[
            "for-each-ref",
            "--format=%(objectname) %(refname)",
            SAVED_WORK_REFS,
        ],
    )?;
    for name in named
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter_map(|(id, name)| (id == commit).then_some(name))
    {
        git(repo_path, &["update-ref", "-d", name, commit])?;
    }
    Ok(None)
}

/// One changed path as it was left. A deleted one has zeros only.
#[derive(Debug, PartialEq, Eq, Hash)]
struct Change {
    mode: String,
    content: String,
    path: String,
}

/// `:<old mode> <mode> <old id> <id> <status>` and the path, each ended by NUL.
/// Fails on anything else: a change that was not understood must not be missed.
fn raw_changes(output: &str) -> Result<Vec<Change>> {
    let mut fields = output.split('\0');
    let mut changes = Vec::new();
    while let Some(field) = fields.next() {
        // An empty commit message leaves a line end before the next entry.
        let entry = field.trim_start_matches('\n');
        if entry.is_empty() {
            continue;
        }
        let parts = entry.split(' ').collect::<Vec<_>>();
        match (parts.as_slice(), fields.next()) {
            (&[first, mode, _, content, _], Some(path)) if first.starts_with(':') => {
                changes.push(Change {
                    mode: mode.to_string(),
                    content: content.to_string(),
                    path: path.to_string(),
                });
            }
            _ => {
                return Err(GwtError::Git(format!(
                    "saved work: Git answered something else than a change: {entry}"
                )))
            }
        }
    }
    Ok(changes)
}

fn is_ancestor(repo_path: &Path, commit: &str, base: &str) -> Result<bool> {
    let output = gwt_core::process::run_git_logged(
        &[
            "--no-replace-objects",
            "merge-base",
            "--is-ancestor",
            commit,
            base,
        ],
        Some(repo_path),
    )
    .map_err(|error| GwtError::Git(format!("saved work: {error}")))?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(GwtError::Git(format!(
            "saved work: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))),
    }
}

/// The files each commit changed, one a line, from few Git calls. What the
/// person set for their own `git log` changes nothing here.
fn changed_files(repo_path: &Path, commits: &[&str]) -> Result<HashMap<String, String>> {
    let mut changed = HashMap::new();
    for part in commits.chunks(NAMES_PER_READ) {
        changed.extend(changed_files_of(repo_path, part)?);
    }
    Ok(changed)
}

fn changed_files_of(repo_path: &Path, commits: &[&str]) -> Result<Vec<(String, String)>> {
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
    args.extend(commits);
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

/// Git as the objects are, whatever `git replace` was told to show instead.
fn git(repo_path: &Path, args: &[&str]) -> Result<String> {
    let args = [&["--no-replace-objects"], args].concat();
    let output = gwt_core::process::run_git_logged(&args, Some(repo_path))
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

    /// Put `files` aside from the commit checked out, as gwt does.
    fn copy_of(repo: &Path, files: &[(&str, Option<&str>)]) -> String {
        let at = run(repo, &["rev-parse", "HEAD"]);
        for (file, text) in files {
            match text {
                Some(text) => std::fs::write(repo.join(file), text).unwrap(),
                None => std::fs::remove_file(repo.join(file)).unwrap(),
            }
        }
        run(repo, &["add", "-A"]);
        run(repo, &["commit", "-q", "--allow-empty", "-m", "saved"]);
        let commit = run(repo, &["rev-parse", "HEAD"]);
        run(repo, &["reset", "-q", "--hard", &at]);
        let label = &commit[..12];
        run(
            repo,
            &[
                "update-ref",
                &format!("{SAVED_WORK_REFS}work/issue-1/20261201T000000Z-{label}"),
                &commit,
            ],
        );
        commit
    }

    fn land(repo: &Path, files: &[(&str, Option<&str>)]) {
        for (file, text) in files {
            match text {
                Some(text) => std::fs::write(repo.join(file), text).unwrap(),
                None => std::fs::remove_file(repo.join(file)).unwrap(),
            }
        }
        run(repo, &["add", "-A"]);
        run(repo, &["commit", "-q", "-m", "landed"]);
        run(repo, &["update-ref", "refs/remotes/origin/develop", "HEAD"]);
    }

    /// worktree-cleanup AC-016: a copy may go only when all of it is merged.
    #[test]
    fn a_copy_stays_while_anything_in_it_is_only_there() {
        const BASE: &str = "refs/remotes/origin/develop";
        let dir = repository();
        let repo = dir.path();
        land(
            repo,
            &[("gone.txt", Some("old\n")), ("[a].txt", Some("1\n"))],
        );
        let why = |commit: &str| why_copy_stays(repo, commit, BASE).unwrap();

        let saved = [
            ("new file.txt", Some("new\n")),
            ("[a].txt", Some("2\n")),
            ("gone.txt", None),
        ];
        let copy = copy_of(repo, &saved);
        assert_eq!(
            why(&copy).unwrap(),
            "Changes are only here: [a].txt, gone.txt, new file.txt"
        );
        // The same work landed in part, then whole, then the files went on.
        land(repo, &[("[a].txt", Some("2\n")), ("gone.txt", None)]);
        assert_eq!(why(&copy).unwrap(), "1 change is only here: new file.txt");
        land(repo, &[("new file.txt", Some("new, and reviewed\n"))]);
        assert_eq!(
            why(&copy).unwrap(),
            "1 change is only here: new file.txt",
            "merged in another state is not this content"
        );
        land(repo, &[("new file.txt", Some("new\n"))]);
        assert_eq!(why(&copy), None);
        land(
            repo,
            &[("new file.txt", Some("later\n")), ("[a].txt", Some("3\n"))],
        );
        assert_eq!(why(&copy), None, "what landed once is in the history");

        // A commit below it that was never merged.
        run(repo, &["checkout", "-q", "-b", "work/issue-1"]);
        run(repo, &["commit", "-q", "--allow-empty", "-m", "not merged"]);
        let on_own = copy_of(repo, &[("new file.txt", Some("new\n"))]);
        assert_eq!(
            why(&on_own).unwrap(),
            "Holds commits that are not in origin/develop"
        );
        // Only the copies gwt set aside are judged, and an unknown base decides
        // nothing.
        let head = run(repo, &["rev-parse", "HEAD"]);
        assert_eq!(why(&head).unwrap(), "It is no longer there");
        assert!(why_copy_stays(repo, &copy, "refs/remotes/origin/none").is_err());
        assert_eq!(list_saved_work(repo, None, 10).unwrap().1, 2);
    }

    /// worktree-cleanup AC-017: only what is merged goes, and nothing but its
    /// own reference.
    #[test]
    fn clearing_a_copy_judges_it_again_and_leaves_the_others() {
        const BASE: &str = "refs/remotes/origin/develop";
        let dir = repository();
        let repo = dir.path();
        land(repo, &[("a.txt", Some("1\n"))]);
        let merged = copy_of(repo, &[("a.txt", Some("2\n"))]);
        let only_here = copy_of(repo, &[("b.txt", Some("mine\n"))]);
        let written = std::cell::Cell::new(false);
        let write = || {
            written.set(true);
            Ok(())
        };
        assert!(clear_copy(repo, &merged, BASE, write).unwrap().is_some());
        assert!(!written.get(), "what stays is not written down as gone");
        assert_eq!(list_saved_work(repo, None, 10).unwrap().1, 2);

        land(repo, &[("a.txt", Some("2\n"))]);
        let head = run(repo, &["rev-parse", "HEAD"]);
        run(repo, &["branch", "other", &merged]);
        let full = || Err(std::io::Error::other("the disk is full"));
        let reason = clear_copy(repo, &merged, BASE, full).unwrap().unwrap();
        assert!(reason.contains("the disk is full"), "{reason}");
        assert_eq!(list_saved_work(repo, None, 10).unwrap().1, 2);
        assert_eq!(clear_copy(repo, &merged, BASE, || Ok(())).unwrap(), None);
        assert!(clear_copy(repo, &only_here, BASE, || Ok(()))
            .unwrap()
            .is_some());
        let (left, total) = list_saved_work(repo, None, 10).unwrap();
        assert_eq!((left[0].commit.as_str(), total), (only_here.as_str(), 1));
        assert_eq!(run(repo, &["rev-parse", "HEAD"]), head);
        assert_eq!(run(repo, &["rev-parse", "other"]), merged);
        assert_eq!(
            clear_copy(repo, &merged, BASE, || Ok(())).unwrap().unwrap(),
            "It is no longer there"
        );
    }

    /// worktree-cleanup FR-026: what cannot be judged stays.
    #[test]
    fn what_gwt_did_not_save_or_cannot_read_stays() {
        const BASE: &str = "refs/remotes/origin/develop";
        let dir = repository();
        let repo = dir.path();
        land(repo, &[("a.txt", Some("1\n")), ("b.txt", Some("1\n"))]);
        let landed = run(repo, &["rev-parse", "HEAD"]);
        let tree = run(repo, &["rev-parse", "HEAD^{tree}"]);
        run(repo, &["tag", "-a", "-m", "by hand", "mine", "HEAD"]);
        let tag = run(repo, &["rev-parse", "refs/tags/mine"]);
        for (label, id) in [("tree", &tree), ("tag", &tag)] {
            run(
                repo,
                &[
                    "update-ref",
                    &format!("{SAVED_WORK_REFS}by-hand/{label}"),
                    id,
                ],
            );
            let reason = why_copy_stays(repo, id, BASE).unwrap().unwrap();
            assert!(reason.contains("can't judge"), "{label}: {reason}");
        }
        let empty = copy_of(repo, &[]);
        let reason = why_copy_stays(repo, &empty, BASE).unwrap().unwrap();
        assert!(reason.contains("No changed file"), "{reason}");

        // Neither a stand-in for a merged commit nor a taste in logs counts.
        let only_here = copy_of(repo, &[("a.txt", Some("mine\n"))]);
        run(repo, &["config", "log.follow", "true"]);
        run(repo, &["replace", &landed, &only_here]);
        assert!(why_copy_stays(repo, &only_here, BASE).unwrap().is_some());
        run(repo, &["replace", "-d", &landed]);
        land(repo, &[("a.txt", None), ("c.txt", Some("1\n"))]);
        land(repo, &[("c.txt", Some("2\n"))]);
        let merged = copy_of(repo, &[("c.txt", Some("3\n"))]);
        land(repo, &[("c.txt", Some("3\n"))]);
        assert_eq!(why_copy_stays(repo, &merged, BASE).unwrap(), None);

        assert!(raw_changes(":100644 100644 a b M").is_err());
        assert!(raw_changes("something else\0a.txt\0").is_err());
    }

    #[test]
    #[cfg(unix)]
    fn a_changed_mode_counts_as_a_change() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = repository();
        let repo = dir.path();
        land(repo, &[("run.sh", Some("#!/bin/sh\n"))]);
        let file = repo.join("run.sh");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        let copy = copy_of(repo, &[]);
        assert_eq!(
            why_copy_stays(repo, &copy, "refs/remotes/origin/develop")
                .unwrap()
                .unwrap(),
            "1 change is only here: run.sh"
        );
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
