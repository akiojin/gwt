//! The branches on GitHub that stay because the user said so
//! (pm-self-completion-operations FR-018, FR-019). This module alone reads and
//! writes the record. What the settings protect is not in it.

use std::{
    collections::BTreeMap,
    fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    time::Duration,
};

use crate::{
    operation_deadline::{lock_exclusive, now, ScopedOperationDeadline},
    user_instruction::{UserInstruction, UserInstructionKind},
};

/// A person names each of these. Nothing is dropped to make room.
const MAX_BRANCHES: usize = 200;

/// A clean-up holds the record while it asks GitHub and deletes. One that hangs
/// must not stop the others for good.
const LONGEST_WAIT: Duration = Duration::from_secs(60);

/// Each branch with the id of the instruction that keeps it.
pub type Retained = BTreeMap<String, String>;

fn store_path(repo: &Path) -> PathBuf {
    crate::pm_peer::project_dir(repo).join("project-state/retained-branches.json")
}

/// The record. One that cannot be read is an error and never an empty one: a
/// clean-up would delete what it holds.
pub fn load(repo: &Path) -> io::Result<Retained> {
    let refused = |error: io::Error| {
        io::Error::new(
            error.kind(),
            format!("the record of the branches the user keeps could not be read: {error}"),
        )
    };
    match fs::read(store_path(repo)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| refused(error.into())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Retained::new()),
        Err(error) => Err(refused(error)),
    }
}

/// The record while nobody else can change it. Whoever deletes a branch on
/// GitHub holds it from before the decision until the deletion is over: nobody
/// is then told that a branch stays which is about to go.
pub struct Held {
    retained: Retained,
    path: PathBuf,
    _lock: fs::File,
}

/// Waits until no one else holds the record, for a minute at most.
pub fn hold(repo: &Path) -> io::Result<Held> {
    let path = store_path(repo);
    fs::create_dir_all(path.parent().expect("record folder"))?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))?;
    let waiting = ScopedOperationDeadline::enter(now() + LONGEST_WAIT);
    lock_exclusive(&lock).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("the record of the branches the user keeps is in use: {error}"),
        )
    })?;
    drop(waiting);
    Ok(Held {
        retained: load(repo)?,
        path,
        _lock: lock,
    })
}

impl Held {
    pub fn retained(&self) -> &Retained {
        &self.retained
    }

    /// The branches are gone with the user's approval.
    pub fn forget(&mut self, branches: &[String]) -> io::Result<()> {
        self.change(|retained| retained.retain(|branch, _| !branches.contains(branch)))
    }

    fn change(&mut self, edit: impl FnOnce(&mut Retained)) -> io::Result<()> {
        let mut after = self.retained.clone();
        edit(&mut after);
        if after != self.retained {
            crate::atomic_file::write_atomic(&self.path, &serde_json::to_vec(&after)?)?;
            self.retained = after;
        }
        Ok(())
    }
}

/// Keep `branch` on the word of the instruction `id`, or say why that one is
/// no proof.
pub fn keep(repo: &Path, branch: &str, id: &str) -> io::Result<()> {
    let instructions = crate::user_instruction::load(repo).map_err(io::Error::other)?;
    proves(&instructions, branch, id).map_err(|reason| {
        io::Error::new(
            ErrorKind::PermissionDenied,
            format!("instruction {id} does not show that the user keeps {branch}: {reason}"),
        )
    })?;
    let mut held = hold(repo)?;
    if !held.retained.contains_key(branch) && held.retained.len() >= MAX_BRANCHES {
        return Err(io::Error::other(format!(
            "{MAX_BRANCHES} branches are kept already; delete one the user gave up with `branch.prune_merged` first"
        )));
    }
    held.change(|retained| {
        retained.insert(branch.into(), id.into());
    })
}

/// Only the user's own words count, and only the latest about this branch.
/// What they mean is for the PM to read; this checks that they are there.
fn proves(instructions: &[UserInstruction], branch: &str, id: &str) -> Result<(), String> {
    let named = instructions
        .iter()
        .find(|entry| entry.id == id)
        .ok_or("this project has no such instruction")?;
    if named.authority.is_none() {
        return Err("it was not matched with a message of the user".into());
    }
    if named.superseded_by.is_some() {
        return Err("it was replaced or withdrawn".into());
    }
    if named.kind == UserInstructionKind::Question {
        return Err("it is a question".into());
    }
    if !names(&named.original, branch, false) {
        return Err("the user's words do not name this branch".into());
    }
    // The record is in the order it was written. Newer words count however they
    // spell the branch: `origin/work/x`, or its page on GitHub.
    let latest = instructions
        .iter()
        .rfind(|entry| {
            entry.authority.is_some()
                && entry.superseded_by.is_none()
                && entry.kind != UserInstructionKind::Question
                && names(&entry.original, branch, true)
        })
        .expect("the named instruction is one of them");
    if latest.id != id {
        return Err(format!(
            "the user spoke of this branch again in instruction {}; read that one",
            latest.id
        ));
    }
    Ok(())
}

/// Whether `text` has `branch` as a whole name: `work/issue-99` is not in
/// `work/issue-9910`. With `in_path`, a `/` may come before and after it.
fn names(text: &str, branch: &str, in_path: bool) -> bool {
    let part =
        |ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') || (ch == '/' && !in_path);
    branch.is_ascii()
        && text.match_indices(branch).any(|(start, _)| {
            let before = text[..start].chars().next_back();
            let mut after = text[start + branch.len()..].chars();
            let next = after.next();
            !before.is_some_and(|ch| part(ch) || ch == '.')
                && !next.is_some_and(part)
                // A full stop ends the sentence; `work/a.b` goes on.
                && !(next == Some('.') && after.next().is_some_and(part))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        test_support::ScopedGwtHome,
        user_instruction::{record, record_from_prompt, UserInstructionInput},
    };

    const BRANCH: &str = "work/issue-9910";

    fn said(
        original: &str,
        kind: UserInstructionKind,
        supersedes: &[&str],
    ) -> UserInstructionInput {
        UserInstructionInput {
            original: original.into(),
            summary: format!("The PM's summary names {BRANCH}"),
            answer: "Noted".into(),
            actions: Vec::new(),
            issue_numbers: Vec::new(),
            kind,
            supersedes: supersedes.iter().map(|id| id.to_string()).collect(),
            authorizations: Vec::new(),
        }
    }

    #[test]
    fn only_the_latest_verified_words_about_the_branch_keep_it() {
        use UserInstructionKind::{OneOff, Question, Standing};
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path().join("home"));
        let repo = home.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        let mut turn = 0;
        let mut user = |original: &str, kind, supersedes: &[&str]| {
            turn += 1;
            record_from_prompt(
                &repo,
                said(original, kind, supersedes),
                "pm",
                &turn.to_string(),
            )
            .unwrap()
            .id
        };
        let refusal = |id: &str| keep(&repo, BRANCH, id).unwrap_err().to_string();

        assert!(refusal("none").contains("no such instruction"));
        let by_pm = record(&repo, said(&format!("Keep {BRANCH}"), OneOff, &[])).unwrap();
        assert!(refusal(&by_pm.id).contains("not matched with a message"));
        let asked = user(&format!("Is {BRANCH} still there?"), Question, &[]);
        assert!(refusal(&asked).contains("question"));
        for other in [
            "Keep work/issue-99100",
            "Keep old/work/issue-9910",
            "Keep work/issue-9910/part",
            "Keep work/issue-9910.old",
            "Keep the branch",
        ] {
            let id = user(other, OneOff, &[]);
            assert!(refusal(&id).contains("do not name"), "{other}");
        }
        let withdrawn = user(&format!("Always keep {BRANCH}."), Standing, &[]);
        user("Never mind", OneOff, &[&withdrawn]);
        assert!(refusal(&withdrawn).contains("withdrawn"));
        assert!(load(&repo).unwrap().is_empty(), "a refusal records nothing");

        let kept = user(
            &format!("{BRANCH}の公開ブランチは消しません。"),
            OneOff,
            &[],
        );
        keep(&repo, BRANCH, &kept).unwrap();
        keep(&repo, BRANCH, &kept).unwrap();
        assert_eq!(
            load(&repo).unwrap(),
            Retained::from([(BRANCH.into(), kept.clone())])
        );

        // A looser mention is no proof, and is still the user's latest word.
        for text in [
            format!("You may delete origin/{BRANCH}."),
            format!("https://github.com/owner/repo/tree/{BRANCH} can go."),
            format!("https://github.com/owner/repo/tree/{BRANCH}/ can go."),
        ] {
            let later = user(&text, OneOff, &[]);
            assert!(refusal(&kept).contains(&later), "{text}");
            assert!(refusal(&later).contains("do not name"), "{text}");
        }
        let later = user(&format!("You may delete {BRANCH}."), OneOff, &[]);
        assert!(refusal(&kept).contains(&later), "{}", refusal(&kept));

        hold(&repo).unwrap().forget(&["work/issue-1".into()]).unwrap();
        assert_eq!(load(&repo).unwrap().len(), 1);
        hold(&repo).unwrap().forget(&[BRANCH.into()]).unwrap();
        assert!(load(&repo).unwrap().is_empty());
    }

    #[test]
    fn a_full_or_unreadable_record_drops_nothing() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path().join("home"));
        let repo = home.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        let id = record_from_prompt(
            &repo,
            said(&format!("Keep {BRANCH}"), UserInstructionKind::OneOff, &[]),
            "pm",
            "1",
        )
        .unwrap()
        .id;
        let full: Retained = (0..MAX_BRANCHES)
            .map(|number| (format!("work/issue-{number}"), "id".into()))
            .collect();
        let mut held = hold(&repo).unwrap();
        held.change(|retained| *retained = full.clone()).unwrap();
        drop(held);
        assert!(keep(&repo, BRANCH, &id).is_err());
        assert_eq!(load(&repo).unwrap(), full);

        fs::write(store_path(&repo), "{").unwrap();
        for result in [
            load(&repo).map(drop),
            keep(&repo, BRANCH, &id),
            hold(&repo).map(drop),
        ] {
            assert!(result
                .unwrap_err()
                .to_string()
                .contains("could not be read"));
        }
        assert_eq!(fs::read(store_path(&repo)).unwrap(), b"{");
    }

    #[test]
    fn a_record_somebody_else_holds_is_not_waited_for_past_the_deadline() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path().join("home"));
        let held = hold(home.path()).unwrap();
        let now = crate::operation_deadline::now();
        let over = crate::operation_deadline::ScopedOperationDeadline::enter(now);
        let refused = hold(home.path()).map(drop).unwrap_err().to_string();
        assert!(refused.contains("in use"), "{refused}");
        drop((over, held));
        hold(home.path()).unwrap();
    }
}
