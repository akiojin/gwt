//! `design.*` operations: the design rules of the project (the
//! design-phase-agent specification, FR-010 and FR-011).

use gwt_github::{client::ApiError, IssueNumber, SectionName, SpecOpsError};

use super::CliEnv;
use crate::design_catalog::{self, Stack, CATALOG_PATH};
use crate::issue_monitor_design_phase::{evaluate_design_decisions, evaluate_design_phase_gate};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesignCommand {
    /// `design.catalog.read`: the items of the catalog and what is wrong with
    /// them.
    Read,
    /// `design.catalog.starter`: a first catalog for this kind of project. It
    /// writes nothing.
    Starter { stacks: Vec<String> },
    /// `design.check`: what the design of an Issue still owes.
    Check { number: u64 },
}

/// The file in the calling worktree, else the one on the integration branch.
fn catalog(root: &std::path::Path) -> Result<Option<design_catalog::ProjectCatalog>, String> {
    match std::fs::read_to_string(root.join(CATALOG_PATH)) {
        Ok(text) => Ok(Some(design_catalog::ProjectCatalog {
            reference: "worktree".to_string(),
            catalog: design_catalog::parse(&text),
        })),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match gwt_git::known_integration_base_branch(root) {
                Some(base) => design_catalog::read_at_base(root, &base),
                None => Ok(None),
            }
        }
        Err(error) => Err(format!("{CATALOG_PATH} could not be read: {error}")),
    }
}

pub(super) fn run<E: CliEnv>(
    env: &mut E,
    command: DesignCommand,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let failed = |message: String| SpecOpsError::from(ApiError::Unexpected(message));
    let root = env.repo_path().to_path_buf();
    let value = match command {
        DesignCommand::Read => {
            let reviews = design_catalog::results::months(&root).map_err(|error| {
                failed(format!("the counted reviews could not be read: {error}"))
            })?;
            match catalog(&root).map_err(failed)? {
                Some(project) => serde_json::json!({
                    "reviews": reviews,
                    "found": true,
                    "path": CATALOG_PATH,
                    "read_from": project.reference,
                    "items": project.catalog.items,
                    "problems": project.catalog.problems,
                }),
                None => serde_json::json!({
                    "reviews": reviews,
                    "found": false,
                    "path": CATALOG_PATH,
                    "next": format!(
                        "This project has no design catalog, so gwt works without design rules. `design.catalog.starter` returns a first one; it takes effect once {CATALOG_PATH} is on the integration branch."
                    ),
                }),
            }
        }
        DesignCommand::Starter { stacks } => {
            let stacks = if stacks.is_empty() {
                design_catalog::detect_stacks(&root)
            } else {
                stacks
                    .iter()
                    .map(|name| Stack::named(name))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(failed)?
            };
            serde_json::json!({
                "path": CATALOG_PATH,
                "stacks": stacks.iter().map(|stack| stack.name()).collect::<Vec<_>>(),
                "markdown": design_catalog::starter(&stacks),
            })
        }
        DesignCommand::Check { number } => {
            let project = catalog(&root).map_err(failed)?;
            let entry = super::issue::load_or_refresh_issue(env, IssueNumber(number), true)?;
            let decisions = design_catalog::entry_decisions(&entry);
            let section = |name: &str| {
                entry
                    .spec_body
                    .sections
                    .get(&SectionName(name.to_string()))
                    .map(String::as_str)
            };
            // A plain Issue has no spec, plan and tasks to complete.
            let mut owed = Vec::new();
            if gwt_github::body::is_spec_body(&entry.snapshot.body) {
                if let Err(failure) =
                    evaluate_design_phase_gate(section("spec"), section("plan"), section("tasks"))
                {
                    owed.push(failure.reason());
                }
            }
            let mut applied = Vec::new();
            if let Some(project) = &project {
                if let Err(failure) =
                    evaluate_design_decisions(decisions.as_deref(), &project.catalog)
                {
                    owed.push(failure.reason());
                }
                applied = design_catalog::named_items(
                    &project.catalog,
                    decisions.as_deref().unwrap_or_default(),
                );
            }
            serde_json::json!({
                "number": number,
                "ready": owed.is_empty(),
                "owed": owed,
                "catalog": project.as_ref().map(|project| project.reference.as_str()),
                "applied": applied,
            })
        }
    };
    out.push_str(&value.to_string());
    out.push('\n');
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::TestEnv;
    use gwt_github::{IssueSnapshot, IssueState, UpdatedAt};

    fn call(env: &mut TestEnv, command: DesignCommand) -> serde_json::Value {
        let mut out = String::new();
        assert_eq!(run(env, command, &mut out).expect("design operation"), 0);
        serde_json::from_str(&out).expect("one JSON object")
    }

    fn issue(number: u64, body: &str) -> IssueSnapshot {
        IssueSnapshot {
            number: IssueNumber(number),
            author_login: None,
            title: "Draw it".into(),
            body: body.into(),
            labels: Vec::new(),
            state: IssueState::Open,
            updated_at: UpdatedAt::new("2026-12-26T00:00:00Z"),
            comments: Vec::new(),
        }
    }

    #[test]
    fn the_catalog_is_offered_read_and_checked() {
        let tmp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(tmp.path().join("home"));
        let root = tmp.path().join("repo");
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(root.join("package.json"), "{}").unwrap();
        let mut env = TestEnv::new(root.clone());
        env.client.seed(issue(1, "## Purpose\n\nx\n"));
        env.client
            .seed(issue(2, "## Design decisions\n\nWe like it simple.\n"));
        env.client
            .seed(issue(3, "## Design decisions\n\nDC-1 for the list.\n"));

        // Without a catalog nothing is asked of a design.
        let missing = call(&mut env, DesignCommand::Read);
        assert_eq!(missing["found"], false);
        let check = call(&mut env, DesignCommand::Check { number: 1 });
        assert_eq!(
            (&check["ready"], &check["catalog"]),
            (&true.into(), &serde_json::Value::Null)
        );

        let starter = call(&mut env, DesignCommand::Starter { stacks: vec![] });
        assert_eq!(starter["stacks"], serde_json::json!(["web"]));
        assert!(!root.join(CATALOG_PATH).exists(), "it writes nothing");
        assert!(run(
            &mut env,
            DesignCommand::Starter {
                stacks: vec!["cobol".into()]
            },
            &mut String::new()
        )
        .is_err());
        std::fs::write(
            root.join(CATALOG_PATH),
            starter["markdown"].as_str().unwrap(),
        )
        .unwrap();

        let read = call(&mut env, DesignCommand::Read);
        assert_eq!(read["problems"], serde_json::json!([]));
        assert_eq!(read["items"][0]["id"], "DC-1");
        for (number, owed) in [(1, "no `Design decisions` section"), (2, "name no item")] {
            let check = call(&mut env, DesignCommand::Check { number });
            assert_eq!(check["ready"], false);
            assert!(check["owed"][0].as_str().unwrap().contains(owed), "{check}");
        }
        let check = call(&mut env, DesignCommand::Check { number: 3 });
        assert_eq!(check["ready"], true, "{check}");
        assert_eq!(check["applied"][0]["id"], "DC-1");
    }
}
