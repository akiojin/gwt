//! What the person answered when gwt asked, once, whether the files of a new
//! project may run code on this computer (first-run-setup FR-052).
//!
//! Only a yes is kept, with the repository it was given for. The start of a
//! tool passes it on (agent-management FR-260), so no other project, folder or
//! account is named anywhere before it is used.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, PoisonError,
    },
};

use gwt_core::repo_hash::{linked_worktree_roots, repository_common_dir};
use serde::{Deserialize, Serialize};

use crate::account_homes::{claude_trusts, folder_before_the_layout_changed};

#[derive(Debug, Serialize, Deserialize)]
struct TrustedFiles {
    /// See [`place_of`].
    place: PathBuf,
    /// See [`MARK`].
    mark: String,
    answered_at: String,
}

/// One file for each place, so that another copy of the same repository keeps
/// its own answer, and the answer is found from every worktree.
fn answer_path(place: &Path) -> PathBuf {
    let name = gwt_core::repo_hash::compute_path_hash(place);
    gwt_core::paths::gwt_home()
        .join("trusted-projects")
        .join(format!("{name}.json"))
}

/// One place for a repository and all its worktrees: its main folder, or the
/// bare repository.
pub(crate) fn place_of(folder: &Path) -> Option<PathBuf> {
    let common = repository_common_dir(&dunce::canonicalize(folder).ok()?)?;
    match common.file_name().is_some_and(|name| name == ".git") {
        true => common.parent().map(Path::to_path_buf),
        false => Some(common),
    }
}

/// The place of the repository that Git itself says `folder` is a main folder
/// or a worktree of, or that a bare repository right below it is. What a file
/// in the folder names is not enough, and neither is a place that holds the
/// person's home: that would speak for much more than one project.
fn own_place(folder: &Path) -> Option<PathBuf> {
    let folder = dunce::canonicalize(folder).ok()?;
    // Another worktree may be on a disk that is away, so only one that has the
    // name of this folder, or one that Git wrote from another place on, is
    // looked at.
    let same = |known: &Path| {
        known
            .file_name()
            .is_none_or(|name| Some(name) == folder.file_name())
            && dunce::canonicalize(known).is_ok_and(|known| known == folder)
    };
    let common = repository_common_dir(&folder)?;
    if !common.parent().is_some_and(same)
        && !linked_worktree_roots(&common)
            .iter()
            .any(|known| same(known))
    {
        return None;
    }
    let place = place_of(&folder)?;
    let home = gwt_config::home::user_home().and_then(|home| dunce::canonicalize(home).ok());
    // The place speaks for every worktree, so the home may be none of them.
    let holds_home = home.is_some_and(|home| {
        let above = |known: &Path| {
            known.file_name().is_none_or(|name| {
                home.ancestors()
                    .any(|above| above.file_name() == Some(name))
            }) && dunce::canonicalize(known).is_ok_and(|known| home.starts_with(known))
        };
        above(&folder)
            || linked_worktree_roots(&common)
                .iter()
                .any(|known| above(known))
            || dunce::canonicalize(&place).map_or(true, |place| home.starts_with(place))
    });
    (!holds_home).then_some(place)
}

/// The mark that a yes leaves in the repository's own settings. No clone brings
/// it along, and gwt takes it over when it changes the layout, so another
/// repository that is put in the same place later is not taken for this one.
const MARK: &str = "gwt.trustmark";

fn git_config(folder: &Path, args: &[&str]) -> io::Result<std::process::Output> {
    let common = repository_common_dir(&dunce::canonicalize(folder)?)
        .ok_or_else(|| io::Error::other("this folder has no Git repository"))?;
    // Naming the file leaves out what it includes.
    gwt_core::process::hidden_command("git")
        .args(["config", "--file"])
        .arg(common.join("config"))
        .args(args)
        .output()
}

fn mark_of(folder: &Path) -> io::Result<Option<String>> {
    let read = git_config(folder, &["--get", MARK])?;
    let mark = String::from_utf8_lossy(&read.stdout).trim().to_string();
    Ok((read.status.success() && !mark.is_empty()).then_some(mark))
}

fn leave_mark(folder: &Path) -> io::Result<String> {
    let mark = uuid::Uuid::new_v4().simple().to_string();
    let written = git_config(folder, &["--replace-all", MARK, &mark])?;
    if !written.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&written.stderr).trim().to_string(),
        ));
    }
    Ok(mark)
}

/// How often the person said no since gwt started.
static NOES: AtomicU64 = AtomicU64::new(0);

/// Which of them was the last one for each place. Held while an answer is kept.
static LAST_NO: Mutex<BTreeMap<PathBuf, u64>> = Mutex::new(BTreeMap::new());

/// What [`answer`] is given with a yes, taken when the person presses Start.
pub fn noes_so_far() -> u64 {
    NOES.load(Ordering::SeqCst)
}

/// Keep the person's answer for the repository in `project_root`. A no takes
/// an earlier yes away, also one that is still on its way: a yes counts only
/// while no other answer for the same place came after `noes`.
pub fn answer(project_root: &Path, trusted: bool, noes: u64) -> io::Result<()> {
    let mut last_no = LAST_NO.lock().unwrap_or_else(PoisonError::into_inner);
    if !trusted {
        let Some(place) = place_of(project_root) else {
            return Ok(());
        };
        let before = folder_before_the_layout_changed(&place);
        let now = NOES.fetch_add(1, Ordering::SeqCst) + 1;
        for place in std::iter::once(place).chain(before) {
            let gone = fs::remove_file(answer_path(&place));
            last_no.insert(place, now);
            match gone {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        return Ok(());
    }
    let place = own_place(project_root)
        .ok_or_else(|| io::Error::other("this folder is not a Git repository of its own"))?;
    if last_no.get(&place).is_some_and(|no| *no > noes) {
        return Err(io::Error::other("it was answered again. Answer once more"));
    }
    let path = answer_path(&place);
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let answer = TrustedFiles {
        place,
        mark: leave_mark(project_root)?,
        answered_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds(),
    };
    let body = serde_json::to_vec_pretty(&answer).map_err(io::Error::other)?;
    gwt_core::atomic_file::write_atomic(&path, &body)
}

/// Whether the person said yes for the repository that `folder` is in, also
/// from before gwt changed its layout.
pub fn is_trusted(folder: &Path) -> io::Result<bool> {
    // Most projects have no answer here, and those look at nothing else.
    let Some(place) = place_of(folder) else {
        return Ok(false);
    };
    let before = folder_before_the_layout_changed(&place);
    let mut places = vec![place];
    places.extend(before);
    places.retain(|place| answer_path(place).exists());
    if places.is_empty() || own_place(folder).is_none() {
        return Ok(false);
    }
    let mark = mark_of(folder)?;
    for place in places {
        match fs::read(answer_path(&place)) {
            Ok(body) => {
                let kept: TrustedFiles = serde_json::from_slice(&body)?;
                if kept.place == place && mark.as_ref() == Some(&kept.mark) {
                    return Ok(true);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

/// Whether to ask about a project that gwt has no record of. Nothing is asked again when every tool
/// that keeps such an answer in `user_home` has a yes already.
pub fn asks(folder: &Path, user_home: &Path) -> bool {
    // Nothing could be kept for it, so the tools ask.
    let Some(place) = own_place(folder) else {
        return false;
    };
    if is_trusted(folder).unwrap_or(false) {
        return false;
    }
    let codex = user_home.join(".codex/config.toml");
    let answers = [
        claude_trusts(&user_home.join(".claude.json"), &place),
        codex
            .exists()
            .then(|| gwt_skills::codex_project_is_trusted(&place, &codex).unwrap_or(false)),
    ];
    let mut answers = answers.into_iter().flatten().peekable();
    answers.peek().is_none() || !answers.all(|trusted| trusted)
}

#[cfg(test)]
mod tests {
    use super::{answer as answer_after, *};

    fn answer(project_root: &Path, trusted: bool) -> io::Result<()> {
        answer_after(project_root, trusted, noes_so_far())
    }

    fn git(args: &[&str], cwd: &Path) {
        let done = gwt_core::process::hidden_command("git")
            .args(["-c", "user.name=x", "-c", "user.email=x@example.invalid"])
            .args(args)
            .current_dir(cwd)
            .status();
        assert!(done.unwrap().success(), "{args:?}");
    }

    /// first-run-setup FR-052: the yes is for this repository, wherever its
    /// worktrees are, and goes on when gwt changes its layout.
    #[test]
    fn a_yes_is_for_one_repository_and_its_worktrees() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = dunce::canonicalize(temp.path()).unwrap();
        let project = root.join("project");
        for name in ["project", "other"] {
            fs::create_dir_all(root.join(name)).unwrap();
            git(&["init", "-q"], &root.join(name));
            git(
                &["commit", "-q", "--allow-empty", "-m", "x"],
                &root.join(name),
            );
        }
        let work = root.join("project-work");
        git(
            &["worktree", "add", "-q", "-b", "t", work.to_str().unwrap()],
            &project,
        );
        let nothing = root.join("nothing");
        fs::create_dir_all(&nothing).unwrap();

        assert!(!is_trusted(&project).unwrap());
        assert!(answer(&nothing, true).is_err());
        answer(&project, true).unwrap();
        answer(&project, false).unwrap();
        answer(&project, false).unwrap();
        assert!(!is_trusted(&project).unwrap());
        answer(&project, true).unwrap();
        assert!(is_trusted(&project).unwrap());
        assert!(is_trusted(&work).unwrap());
        // One that only says that it belongs there.
        fs::write(
            nothing.join(".git"),
            format!("gitdir: {}\n", project.join(".git").display()),
        )
        .unwrap();
        for folder in [&root.join("other"), &root, &nothing] {
            assert!(!is_trusted(folder).unwrap(), "{}", folder.display());
        }
        assert!(answer(&nothing, true).is_err());

        // What the change of the layout leaves behind.
        git(&["worktree", "remove", work.to_str().unwrap()], &project);
        fs::rename(project.join(".git"), project.join("project.git")).unwrap();
        let bare = project.join("project.git");
        git(&["config", "core.bare", "true"], &bare);
        let work = project.join("work");
        git(
            &["worktree", "add", "-q", "-b", "w", work.to_str().unwrap()],
            &bare,
        );
        assert!(!is_trusted(&work).unwrap(), "gwt did not do it");
        gwt_core::config::BareProjectConfig {
            bare_repo_name: "project.git".into(),
            remote_url: None,
            created_at: "2026-12-31T00:00:00Z".into(),
            migrated_from: Some("normal".into()),
        }
        .save(&project)
        .unwrap();
        assert!(is_trusted(&work).unwrap());

        answer(&project, false).unwrap();
        assert!(
            !is_trusted(&work).unwrap(),
            "from before the layout changed"
        );
        answer(&project, true).unwrap();
        assert!(is_trusted(&work).unwrap());
        // The way Git writes it with `worktree.useRelativePaths`.
        fs::write(bare.join("worktrees/work/gitdir"), "../../../work/.git\n").unwrap();
        assert!(is_trusted(&work).unwrap());
        // A yes that was on its way when another project got a no.
        let early = noes_so_far();
        answer(&root.join("other"), false).unwrap();
        answer_after(&project, true, early).unwrap();
        // Another repository that is put in the same place later.
        fs::rename(&project, root.join("gone")).unwrap();
        fs::create_dir_all(&project).unwrap();
        let other = root.join("other");
        git(
            &[
                "clone",
                "-q",
                "--bare",
                other.to_str().unwrap(),
                "project.git",
            ],
            &project,
        );
        assert!(!is_trusted(&project).unwrap());
        assert!(asks(&project, &root.join("nobody")));
        answer(&project, true).unwrap();

        fs::write(answer_path(&bare), "not json").unwrap();
        assert!(is_trusted(&project).is_err());
    }

    /// agent-management FR-260: a yes never speaks for the whole home folder.
    #[test]
    fn the_home_folder_is_never_a_trusted_project() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(&home);
        for folder in [&home, &root] {
            git(&["init", "-q"], folder);
            assert!(!asks(folder, &home), "the tools ask by themselves");
            assert!(answer(folder, true).is_err());
            assert!(!is_trusted(folder).unwrap());
            fs::remove_dir_all(folder.join(".git")).unwrap();
        }
        // Nor for a repository that has the home as one of its worktrees.
        let dotfiles = root.join("dotfiles");
        fs::create_dir_all(&dotfiles).unwrap();
        git(&["init", "-q"], &dotfiles);
        let entry = dotfiles.join(".git/worktrees/home");
        fs::create_dir_all(&entry).unwrap();
        fs::write(entry.join("gitdir"), "../../../../home/.git\n").unwrap();
        assert!(answer(&dotfiles, true).is_err());
        fs::write(entry.join("gitdir"), "../../../../else/.git\n").unwrap();
        answer(&dotfiles, true).unwrap();
        answer(&dotfiles, false).unwrap();
        let inside = home.join("dotfiles");
        fs::rename(&dotfiles, &inside).unwrap();
        fs::write(
            inside.join(".git/worktrees/home/gitdir"),
            "../../../../.git\n",
        )
        .unwrap();
        assert!(answer(&inside, true).is_err());
        // A yes that is overtaken by a no is not kept.
        fs::remove_dir_all(inside.join(".git/worktrees")).unwrap();
        let early = noes_so_far();
        answer(&inside, false).unwrap();
        assert!(answer_after(&inside, true, early).is_err());
        assert!(!is_trusted(&inside).unwrap());
        answer(&inside, true).unwrap();
    }

    /// first-run-setup FR-052: a person whose tools all have a yes is not asked.
    #[test]
    fn a_new_project_is_asked_about_unless_every_tool_was_told() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = dunce::canonicalize(temp.path()).unwrap();
        let (user, project) = (root.join("user"), root.join("project"));
        for folder in [&user.join(".codex"), &project] {
            fs::create_dir_all(folder).unwrap();
        }
        git(&["init", "-q"], &project);
        let name = project.to_str().unwrap().replace('\\', "/");
        let claude = |yes: bool| {
            let said = serde_json::json!({"projects": {&name: {"hasTrustDialogAccepted": yes}}});
            fs::write(user.join(".claude.json"), said.to_string()).unwrap();
        };
        let codex = |level: &str| {
            let name = toml::Value::from(project.to_str().unwrap());
            let said = format!("[projects.{name}]\ntrust_level = \"{level}\"\n");
            fs::write(user.join(".codex/config.toml"), said).unwrap();
        };
        assert!(asks(&project, &user));
        claude(true);
        assert!(!asks(&project, &user));
        codex("untrusted");
        assert!(asks(&project, &user));
        codex("trusted");
        assert!(!asks(&project, &user));
        claude(false);
        assert!(asks(&project, &user));
        answer(&project, true).unwrap();
        assert!(!asks(&project, &user));
    }
}
