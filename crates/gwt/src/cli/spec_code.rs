//! `spec.*` operations: from a specification to its code and back, similar
//! specifications, and what the task decided about them (SPEC spec-management
//! FR-043, FR-046, FR-048).

use std::path::Path;

use gwt_github::{client::ApiError, SpecOpsError};
use gwt_spec_links::{id_of_path, spec_name, words, Role, Spec, SIMILAR};
use serde_json::{json, Value};

use super::CliEnv;
use crate::spec_code::{self, Decision, SpecFiles};

pub(super) mod file;
pub use file::SpecFileCommand;

/// How many specifications `spec.similar` names.
const NEAREST: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpecCommand {
    /// `spec.links` with `path`: the specifications a file names.
    OfFile { path: String },
    /// `spec.links` with `spec`: the code and the tests that name it.
    OfSpec {
        spec: String,
        criterion: Option<String>,
    },
    /// `spec.similar`: the specifications nearest to a draft.
    Similar { text: String, path: Option<String> },
    /// `spec.decision`: what this branch decided.
    Decision,
    /// `spec.decide`: what this branch means for the specifications.
    Decide {
        specs: Vec<String>,
        unchanged: Option<String>,
    },
}

pub(super) fn run<E: CliEnv>(
    env: &mut E,
    command: SpecCommand,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let root = gwt_core::paths::resolve_current_worktree_root(env.repo_path());
    let value =
        answer(&root, command).map_err(|error| SpecOpsError::from(ApiError::Unexpected(error)))?;
    out.push_str(&value.to_string());
    out.push('\n');
    Ok(0)
}

fn answer(root: &Path, command: SpecCommand) -> Result<Value, String> {
    let files = SpecFiles::read(root)
        .map_err(|error| format!("the specifications could not be read: {error}"))?;
    let unreadable: Vec<Value> = files
        .unreadable
        .iter()
        .map(|(path, reason)| json!({ "path": path, "reason": reason }))
        .collect();
    if files.is_empty() {
        let mut none = "This project keeps no specification files (`specs/<area>/<id>.json`). Its specifications are Issues: see `issue.spec.list`.".to_string();
        if !unreadable.is_empty() {
            none.push_str(&format!(" These cannot be read: {}", json!(unreadable)));
        }
        return Err(none);
    }
    let mut found = answer_from(root, files, command)?;
    if !unreadable.is_empty() {
        found["unreadable"] = json!(unreadable);
    }
    Ok(found)
}

fn answer_from(root: &Path, files: SpecFiles, command: SpecCommand) -> Result<Value, String> {
    let read_links = |specs| {
        spec_code::read_links(root, specs)
            .map_err(|error| format!("the code could not be read: {error}"))
    };
    match command {
        SpecCommand::OfFile { path } => {
            let specs = files.specs();
            let text = std::fs::read_to_string(root.join(&path))
                .map_err(|error| format!("{path} could not be read: {error}"))?;
            let path = path.trim_start_matches("./").replace('\\', "/");
            let mut links = gwt_spec_links::Links::default();
            links.read_file(&specs, &path, &text);
            let named: Vec<Value> = links
                .of_file(&path)
                .into_iter()
                .flatten()
                .filter_map(|(id, criteria)| {
                    let mut found = summary(specs.by_id.get(id)?);
                    found["criteria"] = json!(criteria);
                    Some(found)
                })
                .collect();
            Ok(json!({ "path": path, "specs": named, "gone": gone(&links) }))
        }
        SpecCommand::OfSpec { spec, criterion } => {
            let specs = files.specs();
            let id = id_of_path(&spec).unwrap_or(&spec);
            let spec = specs.by_id.get(id).ok_or_else(|| files.missing(id))?;
            if let Some(missing) = criterion
                .as_ref()
                .filter(|criterion| !spec.criteria.contains_key(*criterion))
            {
                return Err(format!("{} has no {missing}", spec.path));
            }
            let links = read_links(&specs)?;
            let places = links.of_spec(&spec.id);
            let of = |criterion: Option<&String>| {
                let places = places.and_then(|places| places.get(&criterion.cloned()));
                let kept = |test: bool| -> Vec<String> {
                    places
                        .into_iter()
                        .flatten()
                        .filter(|place| (place.role == Role::Test) == test)
                        .map(|place| match place.line {
                            Some(line) => format!("{}:{line}", place.path),
                            None => place.path.clone(),
                        })
                        .collect()
                };
                (kept(false), kept(true))
            };
            let mut criteria = Vec::new();
            let mut unnamed = Vec::new();
            for id in spec.criteria.keys() {
                if criterion.as_ref().is_some_and(|asked| asked != id) {
                    continue;
                }
                let (code, tests) = of(Some(id));
                if code.is_empty() && tests.is_empty() {
                    unnamed.push(id);
                } else {
                    criteria.push(json!({ "id": id, "code": code, "tests": tests }));
                }
            }
            let mut found = summary(spec);
            found["criteria"] = json!(criteria);
            found["unnamed"] = json!(unnamed);
            if criterion.is_none() {
                let (code, tests) = of(None);
                found["as_a_whole"] = json!({ "code": code, "tests": tests });
            }
            let binding = format!("{}.bind.yaml", spec_name(&spec.path));
            if root.join(&binding).is_file() {
                found["binding_file"] = json!(binding);
            }
            Ok(found)
        }
        SpecCommand::Similar { text, path } => {
            let text = match &path {
                Some(path) => {
                    let text = std::fs::read_to_string(root.join(path))
                        .map_err(|error| format!("{path} could not be read: {error}"))?;
                    words(path, &text).into_owned()
                }
                None => text,
            };
            let own = path.as_deref().and_then(id_of_path).unwrap_or_default();
            let nearest: Vec<Value> = files
                .corpus()
                .nearest(&text, own, NEAREST)
                .into_iter()
                .map(|found| {
                    json!({
                        "id": found.id,
                        "path": found.path,
                        "title": found.title,
                        "score": (found.score * 100.0).round() / 100.0,
                        "similar": found.score >= SIMILAR,
                    })
                })
                .collect();
            Ok(json!({
                "nearest": nearest,
                "next": "Read the similar ones. When one of them owns the behavior, change that file. When none does, name each similar one in the new file, by its ID, and say where the line between them is.",
            }))
        }
        SpecCommand::Decision => Ok(told(root, &spec_code::load_decision(root))),
        SpecCommand::Decide { specs, unchanged } => {
            let decision = Decision::from_names(&files, &specs, unchanged.as_deref())?;
            spec_code::save_decision(root, &decision)
                .map_err(|error| format!("the decision could not be saved: {error}"))?;
            Ok(told(root, &decision))
        }
    }
}

fn told(root: &Path, decision: &Decision) -> Value {
    let changes = spec_code::branch_changes_a_spec(root);
    json!({
        "decided": decision.is_made() || changes,
        "changes_a_specification": changes,
        "lines": decision.lines(),
        "next": "`pr.create` adds these lines to a body that has none. Decide again when the work turns out to be something else.",
    })
}

fn summary(spec: &Spec) -> Value {
    json!({
        "id": spec.id,
        "path": spec.path,
        "title": spec.title,
        "version": spec.version,
        "current": spec.current,
    })
}

/// Comments whose criterion the specification does not have.
fn gone(links: &gwt_spec_links::Links) -> Vec<Value> {
    links
        .dangling
        .iter()
        .map(
            |found| json!({ "line": found.line, "spec": found.spec, "criterion": found.criterion }),
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use gwt_core::test_support::ScopedGwtHome;

    use super::*;
    use crate::cli::hook::{pm_source_guard::tests::git, spec_decision_guard::tests::project};

    #[test]
    fn a_specification_that_is_not_used_is_named_with_the_reason() {
        let temp = tempfile::tempdir().unwrap();
        let sample = include_str!("../../../../scripts/fixtures/spec-file/sample.json");
        let write = |path: &str, text: &str| {
            std::fs::create_dir_all(temp.path().join(path).parent().unwrap()).unwrap();
            std::fs::write(temp.path().join(path), text).unwrap();
        };
        let near = || SpecCommand::Similar {
            text: "x".to_string(),
            path: None,
        };
        write("specs/api/other.json", "{\"openapi\": \"3.1.0\"}");
        let none = answer(temp.path(), near()).unwrap_err();
        assert!(none.contains("issue.spec.list") && none.contains("specs/api/other.json"));
        write("specs/core/sample.json", sample);
        write("specs/core/sample.md", "---\nid: sample\nversion: 1\n---\n");
        let found = ask(temp.path(), near());
        assert_eq!(found["unreadable"].as_array().unwrap().len(), 2, "{found}");
        assert_eq!(found["unreadable"][1]["path"], "specs/core/sample.md");
        let files = SpecFiles::read(temp.path()).unwrap();
        assert_eq!(files.specs().by_id["sample"].version, 3);
    }

    fn ask(root: &Path, command: SpecCommand) -> Value {
        answer(root, command).expect("an answer")
    }

    /// AC-026: both directions, from the files as they are now.
    #[test]
    fn a_specification_and_its_code_are_found_from_each_other() {
        let folder = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(folder.path().join("home"));
        let root = project(folder.path(), None);
        let of_file = ask(
            &root,
            SpecCommand::OfFile {
                path: "src/seat.rs".into(),
            },
        );
        assert_eq!(of_file["specs"][0]["path"], "specs/core/seat.md");
        assert_eq!(of_file["specs"][0]["criteria"], json!(["FR-001"]));

        // A file git does not know yet counts as well.
        std::fs::create_dir_all(root.join("tests")).unwrap();
        std::fs::write(root.join("tests/seat.rs"), "// seat FR-001\n").unwrap();
        let of_spec = ask(
            &root,
            SpecCommand::OfSpec {
                spec: "specs/core/seat.md".into(),
                criterion: None,
            },
        );
        assert_eq!(
            of_spec["criteria"],
            json!([{ "id": "FR-001", "code": ["src/seat.rs:1"], "tests": ["tests/seat.rs:1"] }])
        );
        assert_eq!(of_spec["unnamed"], json!(["FR-002"]));
        let missing = SpecCommand::OfSpec {
            spec: "seat".into(),
            criterion: Some("FR-009".into()),
        };
        assert_eq!(
            answer(&root, missing).unwrap_err(),
            "specs/core/seat.md has no FR-009"
        );
    }

    /// AC-033: a decision names what exists, is kept for the branch, and is
    /// what the pull request says.
    #[test]
    fn a_decision_is_checked_kept_and_said_in_the_pull_request() {
        let folder = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(folder.path().join("home"));
        let root = project(folder.path(), None);
        let decide = |specs: &[&str], unchanged: Option<&str>| {
            let specs = specs.iter().map(|spec| spec.to_string()).collect();
            let unchanged = unchanged.map(str::to_string);
            answer(&root, SpecCommand::Decide { specs, unchanged })
        };
        for (specs, unchanged) in [
            (&["seats FR-001"][..], None),
            (&["seat"][..], None),
            (&["seat FR-009"][..], None),
            (&[][..], Some("n/a")),
            (&[][..], None),
        ] {
            assert!(decide(specs, unchanged).is_err(), "{specs:?} {unchanged:?}");
        }
        assert_eq!(ask(&root, SpecCommand::Decision)["decided"], false);
        assert_eq!(spec_code::with_decision(&root, "Body"), "Body");

        decide(&["seat FR-001, FR-002"], None).unwrap();
        assert_eq!(ask(&root, SpecCommand::Decision)["decided"], true);
        assert_eq!(
            spec_code::with_decision(&root, "Body"),
            "Body\n\nSpec: specs/core/seat.md FR-001, FR-002\n"
        );
        let own = "Spec unchanged: only a name changes here";
        assert_eq!(spec_code::with_decision(&root, own), own);
    }

    /// AC-037: a decision stays with its work, not with the branch name.
    #[test]
    fn a_branch_that_starts_again_decides_again() {
        let folder = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(folder.path().join("home"));
        let root = project(folder.path(), None);
        let commit = |name: &str| {
            std::fs::write(root.join(name), name).unwrap();
            git(&root, &["add", "."]);
            git(&root, &["commit", "--quiet", "--message", name]);
        };
        // `main` stands in for what was fetched last.
        let share = || {
            git(
                &root,
                &["update-ref", "refs/remotes/origin/develop", "main"],
            );
        };
        share();
        git(&root, &["switch", "--quiet", "--create", "work"]);
        let unchanged = Some("only a name changes here".to_string());
        let specs = Vec::new();
        ask(&root, SpecCommand::Decide { specs, unchanged });
        let decided = || !spec_code::load_decision(&root).lines().is_empty();
        assert!(decided());

        // Own commits, and the work of others merged in, are the same work.
        commit("own");
        assert!(decided());
        git(&root, &["switch", "--quiet", "main"]);
        commit("theirs");
        share();
        git(&root, &["switch", "--quiet", "work"]);
        assert!(decided());
        git(&root, &["merge", "--quiet", "--no-edit", "main"]);
        assert!(decided());
        commit("more");
        assert!(decided());

        // The work lands, and the next task takes the same branch name.
        git(&root, &["switch", "--quiet", "main"]);
        git(&root, &["merge", "--quiet", "--no-ff", "--no-edit", "work"]);
        share();
        git(&root, &["switch", "--quiet", "work"]);
        assert!(!decided(), "the work has landed");
        git(
            &root,
            &["switch", "--quiet", "--force-create", "work", "main"],
        );
        assert!(!decided());
        commit("next");
        assert!(!decided());
        assert_eq!(spec_code::with_decision(&root, "Body"), "Body");
    }

    #[test]
    fn a_project_without_specification_files_is_sent_to_its_issues() {
        let folder = tempfile::tempdir().unwrap();
        let error = answer(folder.path(), SpecCommand::Decision).unwrap_err();
        assert!(error.contains("issue.spec.list"), "{error}");
    }
}
