//! Design work leaves the product's source alone (design-phase-agent FR-003 /
//! AC-004).
//!
//! The Project Manager gives an Issue a kind of work. While that kind is
//! `design`, the session of the Issue writes the spec, the plan and the tasks,
//! and another task builds them. The kind is read each time and not kept from
//! the start of the session, so a change by the Project Manager counts at once.
//!
//! The specification files and the design catalog stay open, and so do notes,
//! temporary folders, other repositories and files git ignores. A program can
//! still write a file unseen; the commit that would take it is refused.

use std::path::{Component, Path};

use gwt_agent::Session;

use super::{commit_area_guard, pm_source_guard, HookEvent, HookOutput};
use crate::agent_names::PresetKind;

/// Denial headline. Stable so the contract is greppable.
pub const DESIGN_SOURCE_EDIT_SUMMARY: &str =
    "Design work does not change product source — write the design into the Issue";

/// Refuse a file tool or a commit that changes the project's source while the
/// Issue of this session is design work.
pub(super) fn evaluate(event: &HookEvent, worktree_root: &Path) -> HookOutput {
    let path = pm_source_guard::first_source_target(
        event,
        worktree_root,
        |root| vec![root.to_path_buf()],
        is_design_file,
    )
    .map(|path| path.display().to_string())
    .or_else(|| {
        commit_area_guard::files_to_commit(event, worktree_root)
            .into_iter()
            .find(|file| !is_design_file(Path::new(file)))
    });
    let Some(path) = path else {
        return HookOutput::Silent;
    };
    match super::workflow_policy::load_session_from_env() {
        Some(session) if design_issue(&session, worktree_root).is_some() => denial(&path),
        _ => HookOutput::Silent,
    }
}

/// The Issue that the calling session plans, where its work is design.
pub(crate) fn planning_issue_of_caller(worktree_root: &Path) -> Option<u64> {
    design_issue(&super::workflow_policy::load_session_from_env()?, worktree_root)
}

fn design_issue(session: &Session, worktree_root: &Path) -> Option<u64> {
    let issue = session.linked_issue_number?;
    is_design_work(worktree_root, issue).then_some(issue)
}

/// Whether the Project Manager gave the Issue the kind `design`.
pub fn is_design_work(project_root: &Path, issue: u64) -> bool {
    let path = crate::scheduler_prefs_path_for_repo_path(project_root);
    crate::load_scheduler_prefs(&path)
        .is_ok_and(|prefs| prefs.issue_work_settings(issue).kind == Some(PresetKind::Design))
}

/// What design work writes in the repository, relative to its root.
fn is_design_file(path: &Path) -> bool {
    path == Path::new(crate::design_catalog::CATALOG_PATH)
        || path.components().next() == Some(Component::Normal("specs".as_ref()))
}

fn denial(path: &str) -> HookOutput {
    HookOutput::pre_tool_use_permission(
        DESIGN_SOURCE_EDIT_SUMMARY,
        format!(
            "`{path}` is product source, and the Project Manager gave this Issue the kind `design`.\n\n\
Write the result where the next task finds it:\n\
1. The `spec`, `plan` and `tasks` of a specification Issue: `issue.spec.create`, `issue.spec.edit`.\n\
2. In a project that keeps its specifications in files: the files under `specs/`, and the rules in `{catalog}`.\n\n\
`design.check` tells what is still missing. Register the work that builds it with `issue.create`: gwt puts it under the theme of this Issue, and the Project Manager starts it. If this Issue is not design work, ask the Project Manager to give it another `kind`.",
            catalog = crate::design_catalog::CATALOG_PATH,
        ),
    )
}

#[cfg(test)]
mod tests {
    use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};
    use serde_json::{json, Value};

    use super::*;
    use crate::{
        cli::hook::pm_source_guard::tests::git, IssueWorkSettingsChange, WorkSettingsAuthor,
    };

    fn decide(root: &Path, kind: PresetKind) {
        crate::mutate_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(root), |prefs| {
            let change = IssueWorkSettingsChange {
                kind: Some(kind),
                ..Default::default()
            };
            prefs
                .set_issue_work_settings(42, change, WorkSettingsAuthor::Pm)
                .unwrap();
        })
        .unwrap();
    }

    /// AC-004: a session on a design Issue changes no product source, by a
    /// file tool or by a commit, and can write the design. The same session
    /// may build once the Project Manager changes the kind.
    #[test]
    fn a_design_session_cannot_change_product_source() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("home"));
        let root = dir.path().join("work");
        for folder in ["src", "specs/core", "docs"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        git(&root, &["init", "--quiet", "--initial-branch=main"]);
        std::fs::write(root.join(".gitignore"), "tasks/\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "--quiet", "--message", "start"]);

        let mut session = Session::new(&root, "work/issue-42", gwt_agent::AgentId::ClaudeCode);
        session.linked_issue_number = Some(42);
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, &session.id);

        let ask = |tool: &str, input: Value| {
            let event = json!({"tool_name": tool, "tool_input": input, "cwd": root});
            let event = HookEvent::read_from_str(&event.to_string())
                .unwrap()
                .unwrap();
            evaluate(&event, &root)
        };
        let write = |file: &str| {
            ask(
                "Write",
                json!({"file_path": root.join(file), "content": ""}),
            )
        };
        let commit = || ask("Bash", json!({"command": "git add -A && git commit -m x"}));

        assert_eq!(write("src/lib.rs"), HookOutput::Silent, "no kind yet");
        assert_eq!(planning_issue_of_caller(&root), None);
        decide(&root, PresetKind::Design);
        assert_eq!(planning_issue_of_caller(&root), Some(42));
        let refusal = write("src/lib.rs");
        assert_eq!(refusal.summary(), DESIGN_SOURCE_EDIT_SUMMARY);
        for way_out in ["issue.spec.edit", "specs/", "ask the Project Manager"] {
            let detail = refusal.permission_decision_reason();
            assert!(detail.contains(way_out), "{detail}");
        }
        let elsewhere = dir.path().join("notes.md").display().to_string();
        for file in [
            "specs/core/scheduler.md",
            "docs/design-catalog.md",
            "tasks/todo.md",
            &elsewhere,
        ] {
            assert_eq!(write(file), HookOutput::Silent, "{file}");
        }

        std::fs::write(root.join("specs/core/new.md"), "x").unwrap();
        assert_eq!(commit(), HookOutput::Silent);
        std::fs::write(root.join("src/lib.rs"), "x").unwrap();
        assert_eq!(commit().summary(), DESIGN_SOURCE_EDIT_SUMMARY);

        decide(&root, PresetKind::Implementation);
        assert_eq!(write("src/lib.rs"), HookOutput::Silent);
        assert_eq!(commit(), HookOutput::Silent);
    }
}
