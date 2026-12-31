//! What the person answered when gwt asked, once, whether the files of a new
//! project may run code on this computer (first-run-setup FR-052).
//!
//! Only a yes is kept, with the repository it was given for. The start of a
//! tool passes it on (agent-management FR-260), so no other project, folder or
//! account is named anywhere before it is used.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::account_homes::{claude_trusts, folder_before_the_layout_changed};

#[derive(Debug, Serialize, Deserialize)]
struct TrustedFiles {
    /// See [`place_of`].
    place: PathBuf,
    answered_at: String,
}

fn answer_path(project_root: &Path) -> PathBuf {
    gwt_core::paths::gwt_project_dir_for_repo_path(project_root)
        .join("project-state/trusted-files.json")
}

/// One place for a repository and all its worktrees: its main folder, or the
/// bare repository.
pub(crate) fn place_of(folder: &Path) -> Option<PathBuf> {
    let common = gwt_core::repo_hash::repository_common_dir(&dunce::canonicalize(folder).ok()?)?;
    match common.file_name().is_some_and(|name| name == ".git") {
        true => common.parent().map(Path::to_path_buf),
        false => Some(common),
    }
}

/// Keep the person's yes for the repository in `project_root`.
pub fn trust(project_root: &Path) -> io::Result<()> {
    let place = place_of(project_root)
        .ok_or_else(|| io::Error::other("this folder has no Git repository"))?;
    let answer = TrustedFiles {
        place,
        answered_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds(),
    };
    let path = answer_path(project_root);
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let body = serde_json::to_vec_pretty(&answer).map_err(io::Error::other)?;
    gwt_core::atomic_file::write_atomic(&path, &body)
}

/// Whether the person said yes for the repository that `folder` is in, also
/// from before gwt changed its layout.
pub fn is_trusted(project_root: &Path, folder: &Path) -> io::Result<bool> {
    let answer: TrustedFiles = match fs::read(answer_path(project_root)) {
        Ok(body) => serde_json::from_slice(&body)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    Ok(place_of(folder).is_some_and(|place| {
        place == answer.place
            || folder_before_the_layout_changed(&place).as_ref() == Some(&answer.place)
    }))
}

/// Whether to ask about a project that gwt has no record of. `folder` is where
/// it is, once it is on this computer. Nothing is asked again when every tool
/// that keeps such an answer in `user_home` has a yes already.
pub fn asks(folder: Option<&Path>, user_home: &Path) -> bool {
    let Some(folder) = folder else {
        return true;
    };
    if is_trusted(folder, folder).unwrap_or(false) {
        return false;
    }
    let Some(place) = place_of(folder) else {
        return true;
    };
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
    use super::*;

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

        assert!(!is_trusted(&project, &project).unwrap());
        assert!(trust(&nothing).is_err());
        trust(&project).unwrap();
        assert!(is_trusted(&project, &project).unwrap());
        assert!(is_trusted(&project, &work).unwrap());
        for folder in [&root.join("other"), &root, &nothing] {
            assert!(!is_trusted(&project, folder).unwrap());
            assert!(!is_trusted(folder, folder).unwrap());
        }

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
        assert!(!is_trusted(&project, &work).unwrap(), "gwt did not do it");
        gwt_core::config::BareProjectConfig {
            bare_repo_name: "project.git".into(),
            remote_url: None,
            created_at: "2026-12-31T00:00:00Z".into(),
            migrated_from: Some("normal".into()),
        }
        .save(&project)
        .unwrap();
        assert!(is_trusted(&project, &work).unwrap());
        assert!(is_trusted(&work, &work).unwrap());

        fs::write(answer_path(&project), "not json").unwrap();
        assert!(is_trusted(&project, &work).is_err());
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
        assert!(asks(None, &user));
        assert!(asks(Some(&project), &user));
        claude(true);
        assert!(!asks(Some(&project), &user));
        codex("untrusted");
        assert!(asks(Some(&project), &user));
        codex("trusted");
        assert!(!asks(Some(&project), &user));
        claude(false);
        assert!(asks(Some(&project), &user));
        trust(&project).unwrap();
        assert!(!asks(Some(&project), &user));
    }
}
