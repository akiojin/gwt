//! The PM's own file edits stop at the project's source (Issue #9150).
//!
//! The PM registers work and hands it to an agent; it never changes product
//! code itself. Until now only its instructions said so, and the PM runs
//! without permission prompts, so a slip went through. This refuses the file
//! tools when they point into a working copy of the PM's project and says how
//! to hand the change over instead.
//!
//! Its runtime directory, its notes, temporary folders and other repositories
//! stay open, and so does a file git ignores: none of them is product source.

use std::path::{Path, PathBuf};

use super::{
    block_file_ops::resolve_path,
    workflow_policy::{event_target_paths, is_file_edit_tool},
    HookEvent, HookOutput,
};

/// Denial headline. Stable so the contract is greppable.
pub const PM_SOURCE_EDIT_SUMMARY: &str =
    "The PM does not edit product source — register the change as an Issue and hand it over";

/// Refuse a file tool that points into a working copy of the PM's project.
/// The caller already knows that this is a PM session.
pub fn evaluate(event: &HookEvent, worktree_root: &Path) -> HookOutput {
    match first_source_target(event, worktree_root, projects_of, |_| false) {
        Some(path) => denial(&path),
        None => HookOutput::Silent,
    }
}

/// The first file that a file tool would change in a working copy of one of
/// the `projects`. `open` names the paths, relative to the working copy, that
/// the caller lets through; a file git ignores is no source either.
pub(super) fn first_source_target(
    event: &HookEvent,
    worktree_root: &Path,
    projects: impl FnOnce(&Path) -> Vec<PathBuf>,
    open: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    if !is_file_edit_tool(event) {
        return None;
    }
    let base = event
        .cwd
        .as_deref()
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| worktree_root.to_path_buf());
    let targets: Vec<PathBuf> = event_target_paths(event)
        .iter()
        .map(|path| base.join(path))
        .map(|path| resolve_path(&path).unwrap_or(path))
        .collect();
    let copies: Vec<(&PathBuf, &Path)> = targets
        .iter()
        .filter_map(|path| Some((path, working_copy(path)?)))
        .filter(|(path, copy)| !path.strip_prefix(copy).is_ok_and(&open))
        .collect();
    if copies.is_empty() {
        return None;
    }
    let projects = projects(worktree_root);
    copies
        .into_iter()
        .find(|(path, copy)| {
            projects
                .iter()
                .any(|project| gwt_core::repo_hash::same_repository(copy, project))
                && !is_ignored(copy, path)
        })
        .map(|(path, _)| path.clone())
}

/// The projects this PM answers for: its own, or for the overall PM every open
/// one.
fn projects_of(worktree_root: &Path) -> Vec<PathBuf> {
    if crate::overall_pm::is_home_worktree(worktree_root) {
        return crate::overall_pm::open_projects()
            .unwrap_or_default()
            .into_iter()
            .map(|project| project.root)
            .collect();
    }
    vec![worktree_root.to_path_buf()]
}

/// The root of the working copy that holds `path`, by its `.git` entry.
fn working_copy(path: &Path) -> Option<&Path> {
    path.ancestors()
        .skip(1)
        .find(|dir| dir.join(".git").exists())
}

/// A file git ignores never becomes part of the product. When git cannot tell,
/// the file counts as source.
fn is_ignored(copy: &Path, path: &Path) -> bool {
    gwt_core::process::hidden_command("git")
        .args(["check-ignore", "--quiet", "--"])
        .arg(path)
        .current_dir(copy)
        .output()
        .is_ok_and(|output| output.status.success())
}

fn denial(path: &Path) -> HookOutput {
    HookOutput::pre_tool_use_permission(
        PM_SOURCE_EDIT_SUMMARY,
        format!(
            "`{}` is in a working copy of the project. The PM decides and registers work; an agent changes the source in its own worktree, where it is tested and reviewed.\n\n\
Hand the change over instead:\n\
1. Find the owner with `issue.spec.list`, then add the change to its open Issue with `issue.comment`, or register one with `issue.create`.\n\
2. Let the scheduler start it: `issue.monitor.queue.push`.\n\n\
What the change should do, and where, goes into that Issue.\n\n\
Notes and checklists stay possible in `$GWT_PM_SCRATCH_DIR`, and so do the runtime directory, temporary folders and files git ignores.",
            path.display()
        ),
    )
}

#[cfg(test)]
pub(super) mod tests {
    use std::path::Path;

    use gwt_core::test_support::ScopedGwtHome;
    use serde_json::{json, Value};

    use super::*;

    pub(in crate::cli::hook) fn git(dir: &Path, args: &[&str]) {
        let status = gwt_core::process::hidden_command("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&status.stderr)
        );
    }

    struct Project {
        dir: tempfile::TempDir,
        _home: ScopedGwtHome,
        _lock: gwt_core::test_support::EnvLockGuard,
    }

    impl Project {
        /// A project with the PM's own checkout and an agent's worktree.
        fn new() -> Self {
            let lock = crate::env_test_lock()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let dir = tempfile::tempdir().unwrap();
            let home = ScopedGwtHome::set(dir.path().join("home"));
            let project = Self {
                dir,
                _home: home,
                _lock: lock,
            };
            let main = project.path("main");
            std::fs::create_dir_all(main.join("src")).unwrap();
            git(&main, &["init", "--quiet", "--initial-branch=main"]);
            std::fs::write(main.join("src/lib.rs"), "").unwrap();
            std::fs::write(main.join(".gitignore"), "tasks/\n").unwrap();
            git(&main, &["add", "."]);
            git(&main, &["commit", "--quiet", "--message", "start"]);
            for name in ["pm/worktree", "work"] {
                let to = project.path(name).display().to_string();
                git(&main, &["worktree", "add", "--quiet", "--detach", &to]);
            }
            for name in ["pm/runtime", "pm-scratch", "elsewhere"] {
                std::fs::create_dir_all(project.path(name)).unwrap();
            }
            git(&project.path("elsewhere"), &["init", "--quiet"]);
            project
        }

        fn path(&self, name: &str) -> std::path::PathBuf {
            self.dir.path().join(name)
        }

        fn call(&self, tool: &str, input: Value) -> HookOutput {
            let event = json!({
                "tool_name": tool,
                "tool_input": input,
                "cwd": self.path("pm/worktree"),
            });
            let event = HookEvent::read_from_str(&event.to_string())
                .unwrap()
                .unwrap();
            evaluate(&event, &self.path("pm/worktree"))
        }
    }

    /// Issue #9150 AC-1: every file tool is refused on the project's source,
    /// in the PM's own checkout as well as in an agent's worktree, and the
    /// refusal names the way out.
    #[test]
    fn the_file_tools_are_refused_on_project_source() {
        let project = Project::new();
        for file in [
            "main/src/lib.rs",
            "work/src/lib.rs",
            "work/src/not/there/yet.rs",
            "work/.git/hooks/pre-commit",
            "pm/worktree/src/lib.rs",
            "pm/worktree/../../work/src/lib.rs",
        ] {
            let path = project.path(file);
            for (tool, input) in [
                ("Edit", json!({"file_path": path})),
                ("Write", json!({"file_path": path, "content": "x"})),
                ("NotebookEdit", json!({"notebook_path": path})),
                (
                    "apply_patch",
                    json!({"command": format!("*** Begin Patch\n*** Update File: {}\n", path.display())}),
                ),
            ] {
                let output = project.call(tool, input);
                assert_eq!(output.summary(), PM_SOURCE_EDIT_SUMMARY, "{tool} {file}");
                let detail = output.permission_decision_reason();
                for way_out in [
                    "issue.create",
                    "issue.monitor.queue.push",
                    "$GWT_PM_SCRATCH_DIR",
                ] {
                    assert!(detail.contains(way_out), "{detail}");
                }
            }
        }
        let relative = project.call("Edit", json!({"file_path": "src/lib.rs"}));
        assert_eq!(relative.summary(), PM_SOURCE_EDIT_SUMMARY);
        let one_of_two = project.call(
            "apply_patch",
            json!("*** Add File: tasks/a.md\n*** Update File: src/lib.rs\n"),
        );
        assert_eq!(one_of_two.summary(), PM_SOURCE_EDIT_SUMMARY);
    }

    /// Issue #9150 AC-2: notes, the runtime directory, temporary folders,
    /// other repositories and files git ignores stay open, and so do the tools
    /// that only read.
    #[test]
    fn everything_that_is_not_project_source_stays_open() {
        let project = Project::new();
        for file in [
            "pm-scratch/notes.md",
            "pm/runtime/plan.md",
            "tmp/draft.md",
            "elsewhere/src/lib.rs",
            "pm/worktree/tasks/lessons.md",
        ] {
            assert_eq!(
                project.call("Write", json!({"file_path": project.path(file)})),
                HookOutput::Silent,
                "{file}"
            );
        }
        for tool in ["Read", "Bash", "Grep"] {
            let input = json!({"file_path": project.path("work/src/lib.rs"), "command": "ls"});
            assert_eq!(project.call(tool, input), HookOutput::Silent, "{tool}");
        }
    }

    /// The overall PM keeps no source of its own. The projects it answers for
    /// are the open ones.
    #[test]
    fn the_overall_pm_is_refused_on_every_open_project() {
        use crate::persistence::{PersistedSessionState, PersistedSessionTabState, ProjectKind};
        let project = Project::new();
        let home = crate::overall_pm::prepare_home().unwrap();
        let edit = |file: &str| {
            let event = json!({
                "tool_name": "Edit",
                "tool_input": {"file_path": project.path(file)},
                "cwd": home,
            });
            let event = HookEvent::read_from_str(&event.to_string())
                .unwrap()
                .unwrap();
            evaluate(&event, &home)
        };
        assert_eq!(edit("work/src/lib.rs"), HookOutput::Silent, "not open");
        crate::persistence::save_session_state(
            &gwt_core::paths::gwt_session_state_path(),
            &PersistedSessionState {
                tabs: vec![PersistedSessionTabState {
                    id: "main".into(),
                    title: "main".into(),
                    project_root: project.path("main"),
                    kind: ProjectKind::Git,
                    migration_pending: false,
                }],
                legacy_active_tab_id: None,
                recent_projects: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(edit("work/src/lib.rs").summary(), PM_SOURCE_EDIT_SUMMARY);
        assert_eq!(edit("elsewhere/src/lib.rs"), HookOutput::Silent);
    }
}
