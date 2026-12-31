//! Product code follows a specification (SPEC spec-management FR-049 and
//! FR-050).
//!
//! Before the first edit of product code, a task decides which specification
//! it works from: it changes the file, names the criterion the code is brought
//! in line with, or says why nothing a specification says changes. And a new
//! specification near a current one names it.
//!
//! SPEC #3245 took an earlier gate of this kind away, because it asked who
//! owned the work and refused what it could not tell. This one asks nothing
//! gwt cannot read from the branch, one call answers it, and it works only
//! where the repository asks for it in [`RULES`]: by a hint once per session,
//! or, when the repository says `stop`, by refusing the edit.

use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
};

use gwt_spec_links::{change::named_near, id_of_path, role, words, Role};
use serde::Deserialize;

use super::{
    block_file_ops::resolve_path,
    commit_area_guard, pm_source_guard,
    workflow_policy::{event_target_paths, is_file_edit_tool, load_session_from_env},
    HookEvent, HookOutput,
};
use crate::spec_code::{self, SpecFiles};

/// Tracked in the repository that wants the rules.
const RULES: &str = "specs/rules.json";
/// Denial headlines. Stable so the contract is greppable.
pub const NO_DECISION_SUMMARY: &str =
    "Decide which specification this task works from before you change product code";
pub const SIMILAR_SPEC_SUMMARY: &str = "This new specification is near one the project has already";
/// Specifications named in one message.
const NAMED: usize = 5;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Off,
    Tell,
    Stop,
}

#[derive(Debug, Default, Deserialize)]
struct Rules {
    /// Product code that changes without a decision.
    #[serde(default)]
    code_without_decision: Mode,
    /// A new specification that does not name the similar one.
    #[serde(default)]
    similar_specification: Mode,
}

impl Rules {
    /// A file that cannot be read tells: the repository asked for the rules,
    /// and a slip in it neither switches them off nor stops every agent.
    fn read(root: &Path) -> Self {
        let told = Self {
            code_without_decision: Mode::Tell,
            similar_specification: Mode::Tell,
        };
        match std::fs::read_to_string(root.join(RULES)) {
            Ok(text) => serde_json::from_str(&text).unwrap_or(told),
            Err(error) if error.kind() == ErrorKind::NotFound => Self::default(),
            Err(_) => told,
        }
    }
}

pub(super) fn evaluate(event: &HookEvent, worktree_root: &Path) -> HookOutput {
    let rules = Rules::read(worktree_root);
    if rules.similar_specification != Mode::Off {
        let similar = similar_specification(event, worktree_root, rules.similar_specification);
        if similar != HookOutput::Silent {
            return similar;
        }
    }
    if rules.code_without_decision != Mode::Off {
        return code_without_decision(event, worktree_root, rules.code_without_decision);
    }
    HookOutput::Silent
}

fn answer(mode: Mode, summary: &str, detail: String) -> HookOutput {
    match mode {
        Mode::Off => HookOutput::Silent,
        Mode::Tell => HookOutput::pre_tool_use_context(format!("{summary}.\n\n{detail}")),
        Mode::Stop => HookOutput::pre_tool_use_permission(summary, detail),
    }
}

// ------------------------------------------------------------ product code

fn code_without_decision(event: &HookEvent, root: &Path, mode: Mode) -> HookOutput {
    let Some(session) = super::GwtSessionId::from_env() else {
        return HookOutput::Silent;
    };
    let Some(path) = product_target(event, root) else {
        return HookOutput::Silent;
    };
    let decision = spec_code::load_decision(root);
    // The cheap answers first: this runs before every edit.
    if decision.is_made()
        || (mode == Mode::Tell && decision.told.iter().any(|told| told == session.as_str()))
        || spec_code::branch_changes_a_spec(root)
        || issue_names_a_spec(root)
    {
        return HookOutput::Silent;
    }
    if mode == Mode::Tell && !spec_code::first_time_told(root, session.as_str()) {
        return HookOutput::Silent;
    }
    answer(mode, NO_DECISION_SUMMARY, how_to_decide(event, root, &path))
}

/// The first product file this tool call changes, or takes into a commit.
fn product_target(event: &HookEvent, root: &Path) -> Option<String> {
    let edited = pm_source_guard::first_source_target(
        event,
        root,
        |root| vec![root.to_path_buf()],
        |path| {
            let path: Vec<&str> = path.iter().filter_map(|part| part.to_str()).collect();
            role(&path.join("/")) != Role::Product
        },
    );
    if let Some(path) = edited {
        let working_copy = path.ancestors().find(|folder| folder.join(".git").exists());
        return working_copy
            .and_then(|copy| spec_code::relative(copy, &path))
            .or_else(|| Some(path.display().to_string()));
    }
    commit_area_guard::files_to_commit(event, root)
        .into_iter()
        .find(|file| role(file) == Role::Product)
}

/// An Issue that takes criteria on has made the decision for its task.
fn issue_names_a_spec(root: &Path) -> bool {
    let issue = load_session_from_env().and_then(|session| session.linked_issue_number);
    let cache = crate::issue_cache::issue_cache_root_for_repo_path(root);
    let (Some(issue), Some(cache)) = (issue, cache) else {
        return false;
    };
    gwt_github::Cache::new(cache)
        .load_entry(gwt_github::IssueNumber(issue))
        .is_some_and(|entry| !crate::spec_assignments::spec_claims(&entry.snapshot.body).is_empty())
}

fn how_to_decide(event: &HookEvent, root: &Path, path: &str) -> String {
    let mut named = String::new();
    if let (Ok(files), Ok(text)) = (
        SpecFiles::read(root),
        std::fs::read_to_string(root.join(path)),
    ) {
        let specs = files.specs();
        for found in named_near(&specs, path, &text, &edited_lines(event, &text))
            .iter()
            .take(NAMED)
        {
            let criteria: Vec<&str> = found.criteria.iter().map(String::as_str).collect();
            if let Some(spec) = specs.by_id.get(&found.spec) {
                named.push_str(&format!(
                    "- {} {} ({})\n",
                    spec.path,
                    criteria.join(", "),
                    spec.title
                ));
            }
        }
    }
    if named.is_empty() {
        named = "- no comment there names one: `spec.links`, `gwt-search` and the files under `specs/` tell\n".to_string();
    }
    format!(
        "`{path}` is product code, and nothing on this branch says what the task means for the specifications.\n\n\
The code there names:\n{named}\n\
Do one of these:\n\
1. The behavior changes: change the specification first, in this branch. An existing one, wherever one owns the behavior.\n\
2. The specification says it already and the code does not: `spec.decide` with `{{\"specs\":[\"<spec ID> FR-001\"]}}`.\n\
3. Nothing a specification says changes: `spec.decide` with `{{\"unchanged\":\"<the reason in a sentence>\"}}`.\n\n\
The decision holds for this branch, and `pr.create` puts it into the pull request."
    )
}

/// Where the text an edit replaces stands now.
fn edited_lines(event: &HookEvent, text: &str) -> Vec<usize> {
    let input = event.tool_input.as_ref();
    let old = input
        .and_then(|input| input.get("old_string"))
        .and_then(serde_json::Value::as_str)
        .filter(|old| !old.is_empty());
    old.and_then(|old| text.find(old))
        .map(|at| vec![text[..at].lines().count().max(1)])
        .unwrap_or_default()
}

// ------------------------------------------------------ new specifications

fn similar_specification(event: &HookEvent, root: &Path, mode: Mode) -> HookOutput {
    if !is_file_edit_tool(event) {
        return HookOutput::Silent;
    }
    let new = written_files(event).into_iter().find_map(|(path, text)| {
        let path = event.command_cwd(root).join(path);
        let name = spec_code::relative(&resolved(root), &resolved(&path))?;
        (id_of_path(&name).is_some() && !path.exists()).then_some((name, text))
    });
    let (Some((new, text)), Ok(files)) = (new, SpecFiles::read(root)) else {
        return HookOutput::Silent;
    };
    let own = id_of_path(&new).unwrap_or_default();
    let similar = files.corpus().unexplained(&words(&new, &text), own);
    if similar.is_empty() {
        return HookOutput::Silent;
    }
    let listed: String = similar
        .iter()
        .map(|found| format!("- {} ({})\n", found.path, found.title))
        .collect();
    answer(
        mode,
        SIMILAR_SPEC_SUMMARY,
        format!(
            "`{new}` is new and does not name:\n{listed}\n\
Read them first. When one of them owns the behavior, change that file and do not add this one: two specifications of one behavior drift apart. When none does, write in the new file, with the ID of each, where the line between them is, and write the file again."
        ),
    )
}

fn resolved(path: &Path) -> PathBuf {
    resolve_path(path).unwrap_or_else(|| path.to_path_buf())
}

/// The files that a tool writes whole, with their text.
fn written_files(event: &HookEvent) -> Vec<(String, String)> {
    let Some(input) = event.tool_input.as_ref() else {
        return Vec::new();
    };
    let text = |key: &str| input.get(key).and_then(serde_json::Value::as_str);
    if event.tool_name.as_deref() != Some("apply_patch") {
        let Some(content) = text("content") else {
            return Vec::new();
        };
        let paths = event_target_paths(event).into_iter();
        return paths.map(|path| (path, content.to_string())).collect();
    }
    let patch = input.as_str().or_else(|| {
        ["patch", "input", "content", "cmd", "command"]
            .into_iter()
            .find_map(text)
    });
    let mut files: Vec<(String, String)> = Vec::new();
    let mut adding = false;
    for line in patch.unwrap_or_default().lines() {
        if let Some(path) = line.strip_prefix("*** Add File: ") {
            files.push((path.trim().to_string(), String::new()));
            adding = true;
        } else if line.starts_with("*** ") {
            adding = false;
        } else if let (true, Some(added), Some((_, text))) =
            (adding, line.strip_prefix('+'), files.last_mut())
        {
            text.push_str(added);
            text.push('\n');
        }
    }
    files
}

#[cfg(test)]
pub(crate) mod tests {
    use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};
    use serde_json::{json, Value};

    use super::*;
    use crate::cli::hook::pm_source_guard::tests::git;

    const SEAT: &str = "---\nid: seat\ntitle: 担当の席を残す\nversion: 1\nstatus: current\nissues: []\n---\n\n## 目的と対象範囲\n\n担当の席を、gwt を閉じても残す。席は端末とその会話を持つ。\n\n## 機能要件\n\n- **FR-001**: 席は gwt を閉じても残る。\n- **FR-002**: 残った席へ、次の起動で戻る。\n";

    /// A repository with one specification, one file that keeps it, and the
    /// given rules.
    pub(crate) fn project(folder: &Path, rules: Option<&str>) -> PathBuf {
        let root = folder.join("work");
        for (path, text) in [
            ("specs/core/seat.md", SEAT),
            ("src/seat.rs", "// seat FR-001\nfn seat() {}\n"),
            (RULES, rules.unwrap_or("{}")),
        ] {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        if rules.is_none() {
            std::fs::remove_file(root.join(RULES)).unwrap();
        }
        git(&root, &["init", "--quiet", "--initial-branch=main"]);
        git(&root, &["add", "."]);
        git(&root, &["commit", "--quiet", "--message", "start"]);
        root
    }

    fn ask(root: &Path, tool: &str, input: Value) -> HookOutput {
        let event = json!({"tool_name": tool, "tool_input": input, "cwd": root});
        let event = HookEvent::read_from_str(&event.to_string())
            .unwrap()
            .unwrap();
        evaluate(&event, root)
    }

    fn write(root: &Path, file: &str, text: &str) -> HookOutput {
        let input = json!({"file_path": root.join(file), "content": text});
        ask(root, "Write", input)
    }

    fn session(id: &str) -> ScopedEnvOverride {
        ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, id)
    }

    const STOP: &str = r#"{"code_without_decision":"stop","similar_specification":"stop"}"#;
    const TELL: &str = r#"{"code_without_decision":"tell","similar_specification":"tell"}"#;

    fn denied(output: &HookOutput, headline: &str) -> bool {
        matches!(output, HookOutput::PreToolUsePermission { summary, .. } if summary == headline)
    }

    /// AC-034: with `stop`, product code waits for a decision, by a file tool
    /// or a commit. Tests, specifications and documents do not.
    #[test]
    fn product_code_waits_for_a_decision() {
        let folder = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(folder.path().join("home"));
        let _session = session("one");
        let root = project(folder.path(), Some(STOP));

        let refused = write(&root, "src/seat.rs", "");
        assert!(denied(&refused, NO_DECISION_SUMMARY), "{refused:?}");
        let HookOutput::PreToolUsePermission { detail, .. } = &refused else {
            unreachable!()
        };
        assert!(detail.contains("specs/core/seat.md FR-001"), "{detail}");
        for open in ["tests/seat.rs", "docs/seat.md", "specs/core/seat.md"] {
            assert_eq!(write(&root, open, ""), HookOutput::Silent, "{open}");
        }
        let commit = json!({"command": "git add -A && git commit -m x"});
        std::fs::write(root.join("src/seat.rs"), "fn seat() { two() }\n").unwrap();
        let taken = ask(&root, "Bash", commit.clone());
        assert!(denied(&taken, NO_DECISION_SUMMARY), "{taken:?}");

        let files = SpecFiles::read(&root).unwrap();
        let decision =
            spec_code::Decision::from_names(&files, &["seat FR-001".to_string()], None).unwrap();
        spec_code::save_decision(&root, &decision).unwrap();
        assert_eq!(write(&root, "src/seat.rs", ""), HookOutput::Silent);
        assert_eq!(ask(&root, "Bash", commit), HookOutput::Silent);

        // Another branch is another task.
        git(&root, &["switch", "--quiet", "--create", "next"]);
        assert!(denied(
            &write(&root, "src/seat.rs", ""),
            NO_DECISION_SUMMARY
        ));
        std::fs::write(
            root.join("specs/core/seat.md"),
            SEAT.replace("残る", "残す"),
        )
        .unwrap();
        assert_eq!(write(&root, "src/seat.rs", ""), HookOutput::Silent);
    }

    /// AC-035: with `tell`, a session hears it once and works on. Without the
    /// rules file nothing happens, and an unreadable one tells.
    #[test]
    fn a_hint_comes_once_and_only_where_the_repository_asks() {
        let folder = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(folder.path().join("home"));
        let root = project(folder.path(), None);
        let _session = session("one");
        assert_eq!(write(&root, "src/seat.rs", ""), HookOutput::Silent);

        for rules in [TELL, "{ not json"] {
            std::fs::write(root.join(RULES), rules).unwrap();
            let _session = session(rules);
            let told = write(&root, "src/seat.rs", "");
            assert!(
                matches!(&told, HookOutput::PreToolUseAdditionalContext(text) if text.contains("spec.decide")),
                "{told:?}"
            );
            assert_eq!(write(&root, "src/seat.rs", ""), HookOutput::Silent);
        }
    }

    /// AC-036: a new specification names the similar one. Changing a file
    /// that exists is always possible.
    #[test]
    fn a_new_specification_names_the_similar_one() {
        let folder = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(folder.path().join("home"));
        let root = project(folder.path(), Some(STOP));
        let near = SEAT.replace("id: seat", "id: seat-restore").replace(
            "FR-002**: 残った席へ、次の起動で戻る",
            "FR-002**: 席は会話も残す",
        );
        let file = "specs/core/seat-restore.md";
        assert!(denied(&write(&root, file, &near), SIMILAR_SPEC_SUMMARY));
        let added: String = near.lines().map(|line| format!("+{line}\n")).collect();
        let patch = format!("*** Begin Patch\n*** Add File: {file}\n{added}*** End Patch\n");
        let patched = ask(&root, "apply_patch", json!({ "input": patch }));
        assert!(denied(&patched, SIMILAR_SPEC_SUMMARY), "{patched:?}");
        let named = near.replace("## 機能要件", "席そのものは seat が持つ。\n\n## 機能要件");
        assert_eq!(write(&root, file, &named), HookOutput::Silent);
        assert_eq!(
            write(&root, "specs/core/seat.md", &near),
            HookOutput::Silent
        );
    }
}
