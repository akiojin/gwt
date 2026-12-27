use super::*;
use gwt_core::process_console::SpawnOutput;
use std::{collections::HashMap, io, sync::Mutex};

fn output(code: i32, stdout: &str) -> SpawnOutput {
    SpawnOutput {
        exit_code: Some(code),
        stdout: stdout.to_owned(),
        stderr: String::new(),
        stdout_lines: 0,
        stderr_lines: 0,
    }
}

type Asked = Arc<Mutex<Vec<String>>>;

/// GitHub answering `answers` (path under the repository, status, body), 404
/// for the rest. `git` runs for real.
fn github_with(answers: &[(&str, u16, Value)]) -> (Arc<Probe>, Asked) {
    let answers: HashMap<String, (u16, String)> = answers
        .iter()
        .map(|(path, status, body)| {
            (
                format!("repos/example/app{path}"),
                (*status, body.to_string()),
            )
        })
        .collect();
    let asked = Asked::default();
    let log = Arc::clone(&asked);
    let probe: Arc<Probe> = Arc::new(move |program: &str, args: &[&str]| {
        if program == "git" {
            let run = gwt_core::process::hidden_command("git")
                .args(args)
                .output()?;
            return Ok(output(
                run.status.code().unwrap_or(1),
                &String::from_utf8_lossy(&run.stdout),
            ));
        }
        let path = *args.last().unwrap();
        log.lock().unwrap().push(path.to_owned());
        let (status, body) = answers
            .get(path)
            .cloned()
            .unwrap_or((404, "{\"message\":\"Not Found\"}".into()));
        Ok(output(
            i32::from(status >= 400),
            &format!("HTTP/2.0 {status} Status\r\nX-Oauth-Scopes: repo\r\n\r\n{body}"),
        ))
    });
    (probe, asked)
}

fn issue(author: &str) -> Value {
    serde_json::json!({ "number": 1, "user": { "login": author } })
}

fn repository(push: bool) -> Value {
    serde_json::json!({ "default_branch": "main", "permissions": { "push": push } })
}

fn inspect_app(answers: &[(&str, u16, Value)]) -> ProjectInspection {
    inspect(
        &ProjectSource::Github("example/app".into()),
        None,
        &github_with(answers).0,
        &|_| {},
    )
    .unwrap()
}

#[test]
fn a_github_project_reports_what_was_read() {
    let mut pull_request = issue("owner");
    pull_request["pull_request"] = serde_json::json!({});
    let report = inspect_app(&[
        ("", 200, repository(true)),
        (
            "/branches/develop",
            200,
            serde_json::json!({ "protection": { "required_status_checks": {
                "contexts": ["Test"],
                "checks": [{ "context": "Test" }, { "context": "Lint" }],
            } } }),
        ),
        (
            "/rules/branches/develop?per_page=100",
            200,
            serde_json::json!([
                { "type": "deletion" },
                { "type": "required_status_checks", "parameters": {
                    "required_status_checks": [{ "context": "Lint" }, { "context": "Build" }],
                } },
            ]),
        ),
        (
            "/branches?per_page=100",
            200,
            serde_json::json!([{ "name": "develop" }, { "name": "main" }, { "name": "work/issue-1" }]),
        ),
        (
            "/issues?state=open&per_page=100",
            200,
            serde_json::json!([
                issue("owner"),
                issue("guest"),
                issue("guest"),
                issue("reader"),
                pull_request
            ]),
        ),
        (
            "/collaborators/owner/permission",
            200,
            serde_json::json!({ "permission": "admin" }),
        ),
        (
            "/collaborators/reader/permission",
            200,
            serde_json::json!({ "permission": "read" }),
        ),
        (
            "/contents?ref=develop",
            200,
            serde_json::json!([
                { "type": "file", "name": "README.md" },
                { "type": "file", "name": "CLAUDE.md" },
                { "type": "file", "name": "AGENTS.md" },
                { "type": "dir", "name": "GEMINI.md" },
            ]),
        ),
    ]);
    assert_eq!(
        report,
        ProjectInspection {
            repository: Some("example/app".into()),
            can_write: Some(true),
            base_branch: Some("develop".into()),
            branches: vec!["develop".into(), "main".into()],
            required_checks: Some(3),
            force_push_refused: None,
            issues: Some(IssueSummary {
                open: 4,
                more: false,
                outside: 3,
                unconfirmed: 0,
            }),
            instructions: Some(vec!["AGENTS.md".into(), "CLAUDE.md".into()]),
            folder: None,
        }
    );
}

// first-run-setup FR-027: the same two conditions as the scheduler's.
#[test]
fn a_branch_that_takes_force_pushes_is_told_apart() {
    let inspected = |rules: Value, protection: (u16, Value)| {
        let report = inspect_app(&[
            ("", 200, repository(true)),
            (
                "/branches/develop",
                200,
                serde_json::json!({ "protection": { "required_status_checks": { "contexts": ["Test"] } } }),
            ),
            ("/rules/branches/develop?per_page=100", 200, rules),
            ("/branches/develop/protection", protection.0, protection.1),
        ]);
        assert_eq!(report.required_checks, Some(1));
        report.force_push_refused
    };
    let none = || serde_json::json!([]);
    let allows =
        |enabled: bool| serde_json::json!({ "allow_force_pushes": { "enabled": enabled } });
    assert_eq!(inspected(none(), (200, allows(false))), Some(true));
    assert_eq!(inspected(none(), (200, allows(true))), Some(false));
    let by_rule = serde_json::json!([{ "type": "non_fast_forward" }]);
    assert_eq!(inspected(by_rule, (404, Value::Null)), Some(true));
    let unprotected = serde_json::json!({ "message": "Branch not protected" });
    assert_eq!(inspected(none(), (404, unprotected)), Some(false));
    let hidden = serde_json::json!({ "message": "Not Found" });
    assert_eq!(inspected(none(), (404, hidden)), None);
}

#[test]
fn without_develop_the_default_branch_is_the_base() {
    let report = inspect_app(&[("", 200, repository(true))]);
    assert_eq!(report.base_branch.as_deref(), Some("main"));
}

// workspace-initialization FR-070: the screen shows the checks of the branch the
// person chose, and a name nobody has is refused before anything is opened.
#[test]
fn a_chosen_branch_is_read_instead() {
    let (probe, asked) = github_with(&[
        ("", 200, repository(true)),
        ("/branches/develop", 200, serde_json::json!({})),
        ("/branches/release%2Fnext", 200, serde_json::json!({})),
        (
            "/rules/branches/release%2Fnext?per_page=100",
            200,
            serde_json::json!([]),
        ),
    ]);
    let source = ProjectSource::Github("example/app".into());
    let report = inspect(&source, Some("release/next"), &probe, &|_| {}).unwrap();
    assert_eq!(report.base_branch.as_deref(), Some("release/next"));
    assert_eq!(report.required_checks, Some(0));
    assert!(!asked
        .lock()
        .unwrap()
        .contains(&"repos/example/app/branches/develop".to_owned()));
    let refused = inspect(&source, Some("gone"), &probe, &|_| {}).unwrap_err();
    assert_eq!(refused, "This repository has no branch named gone.");
}

#[test]
fn what_could_not_be_read_is_not_reported_as_none_there() {
    let report = inspect_app(&[
        ("", 200, repository(true)),
        ("/branches/develop", 502, Value::Null),
        ("/issues?state=open&per_page=100", 502, Value::Null),
    ]);
    assert_eq!(
        report.base_branch, None,
        "an error is not an absent develop"
    );
    assert_eq!(report.required_checks, None);
    assert_eq!(report.issues, None);

    // One of the two places that can require checks is unread.
    let report = inspect_app(&[
        ("", 200, repository(true)),
        ("/branches/develop", 200, serde_json::json!({})),
        ("/rules/branches/develop?per_page=100", 403, Value::Null),
    ]);
    assert_eq!(report.required_checks, None);
}

#[test]
fn an_author_without_a_read_permission_is_unconfirmed() {
    let issues = serde_json::json!([issue("owner"), issue("ghostly"), { "user": null }]);
    // Cannot write: nobody's permission can be read.
    let (probe, asked) = github_with(&[
        ("", 200, repository(false)),
        ("/issues?state=open&per_page=100", 200, issues.clone()),
    ]);
    let report = inspect(
        &ProjectSource::Github("example/app".into()),
        None,
        &probe,
        &|_| {},
    )
    .unwrap();
    assert_eq!(report.can_write, Some(false));
    let summary = report.issues.unwrap();
    assert_eq!(
        (summary.open, summary.outside, summary.unconfirmed),
        (3, 0, 3)
    );
    assert!(!asked
        .lock()
        .unwrap()
        .iter()
        .any(|path| path.contains("collaborators")));

    let summary = inspect_app(&[
        ("", 200, repository(true)),
        ("/issues?state=open&per_page=100", 200, issues),
        (
            "/collaborators/owner/permission",
            200,
            serde_json::json!({ "permission": "write" }),
        ),
        ("/collaborators/ghostly/permission", 500, Value::Null),
    ])
    .issues
    .unwrap();
    assert_eq!(
        (summary.open, summary.outside, summary.unconfirmed),
        (3, 0, 2)
    );
}

#[test]
fn a_repository_that_cannot_be_opened_says_why() {
    let refused = |answers: &[(&str, u16, Value)], name: &str| {
        inspect(
            &ProjectSource::Github(name.into()),
            None,
            &github_with(answers).0,
            &|_| {},
        )
        .unwrap_err()
    };
    assert!(refused(&[], "example/app").contains("was not found"));
    assert!(refused(&[("", 401, Value::Null)], "example/app").contains("Sign in"));
    for name in [
        "app",
        "a/b/c",
        "example/",
        "example/..",
        "example/app?x=1",
        "example/a b",
    ] {
        assert!(refused(&[], name).contains("owner/name"), "{name}");
    }
    let offline: Arc<Probe> = Arc::new(|_: &str, _: &[&str]| Err(io::ErrorKind::TimedOut.into()));
    assert!(inspect(
        &ProjectSource::Github("example/app".into()),
        None,
        &offline,
        &|_| {}
    )
    .unwrap_err()
    .contains("Could not reach GitHub"));
}

#[test]
fn a_request_names_one_place() {
    let github = |name: &str| ProjectSource::from_request(Some(name.into()), None);
    let app = Ok(ProjectSource::Github("example/app".into()));
    assert_eq!(github(" example/app "), app);
    assert_eq!(github("https://github.com/example/app.git"), app);
    assert_eq!(github("git@github.com:example/app.git"), app);
    assert!(github("https://example.com/example/app").is_err());
    assert!(ProjectSource::from_request(None, None).is_err());
    assert!(ProjectSource::from_request(Some("a/b".into()), Some("/tmp".into())).is_err());
}

#[test]
fn branch_names_are_encoded_for_the_api() {
    assert_eq!(encoded("release/1.x"), "release%2F1.x");
    assert_eq!(encoded("a b&c#d"), "a%20b%26c%23d");
}

fn git(path: &Path, args: &[&str]) {
    let run = gwt_core::process::hidden_command("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(path)
        .output()
        .unwrap();
    assert!(run.status.success(), "{args:?}: {run:?}");
}

#[test]
fn an_ordinary_checkout_reports_its_changes_and_the_space_it_needs() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path();
    git(path, &["init", "-q", "-b", "main"]);
    std::fs::write(path.join("AGENTS.md"), "rules\n").unwrap();
    git(path, &["add", "."]);
    git(path, &["commit", "-qm", "first"]);
    git(
        path,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/example/app.git",
        ],
    );
    std::fs::write(path.join("AGENTS.md"), "new rules\n").unwrap();
    std::fs::write(path.join("a b.txt"), "x").unwrap();
    let before = std::fs::read_dir(path).unwrap().count();

    // Offline: the folder is still described.
    let (probe, _) = github_with(&[("", 500, Value::Null)]);
    let report = inspect(&ProjectSource::Folder(path.into()), None, &probe, &|_| {}).unwrap();
    assert_eq!(report.repository.as_deref(), Some("example/app"));
    assert_eq!(report.can_write, None);
    assert_eq!(report.instructions, Some(vec!["AGENTS.md".to_owned()]));
    let folder = report.folder.unwrap();
    assert_eq!(folder.shape, FolderShape::Checkout);
    assert_eq!(folder.uncommitted, Some(2));
    let space = folder.space.unwrap();
    assert!(space.needed_bytes > 0 && space.free_bytes > 0);
    assert_eq!(std::fs::read_dir(path).unwrap().count(), before);

    let (probe, _) = github_with(&[("", 200, repository(true))]);
    let report = inspect(&ProjectSource::Folder(path.into()), None, &probe, &|_| {}).unwrap();
    assert_eq!(report.can_write, Some(true));
    assert_eq!(report.base_branch.as_deref(), Some("main"));
    assert_eq!(report.folder.unwrap().uncommitted, Some(2));
}

#[test]
fn a_folder_without_git_is_only_described() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("note.txt"), "x").unwrap();
    let (probe, asked) = github_with(&[]);
    let report = inspect(
        &ProjectSource::Folder(temp.path().into()),
        None,
        &probe,
        &|_| {},
    )
    .unwrap();
    assert_eq!(report.folder.unwrap().shape, FolderShape::NoGit);
    assert_eq!(report.repository, None);
    assert!(asked.lock().unwrap().is_empty());
    assert!(!temp.path().join(".git").exists());
    assert!(inspect(
        &ProjectSource::Folder(temp.path().join("gone")),
        None,
        &probe,
        &|_| {}
    )
    .is_err());
}

#[test]
fn space_is_enough_only_when_it_covers_the_need() {
    let space = |needed_bytes, free_bytes| SpaceReport {
        needed_bytes,
        free_bytes,
    };
    assert!(space(10, 10).is_enough());
    assert!(!space(11, 10).is_enough());
}

// workspace-initialization FR-055: the folder that stops the change is named.
#[test]
fn locked_work_folders_are_named() {
    let list = "worktree /src/app\nHEAD 1\nbranch refs/heads/main\n\n\
                worktree /src/app fix\nHEAD 2\nbranch refs/heads/locked\nlocked on a drive\n\n\
                worktree /src/old\nHEAD 3\ndetached\nlocked\n";
    assert_eq!(locked_worktrees(list), ["/src/app fix", "/src/old"]);
}

#[test]
fn each_part_is_named_before_it_is_read() {
    let probe = github_with(&[
        ("", 200, repository(true)),
        ("/branches/develop", 404, Value::Null),
    ])
    .0;
    let heard = std::sync::Mutex::new(Vec::new());
    let source = ProjectSource::Github("example/app".into());
    inspect(&source, None, &probe, &|step| {
        heard.lock().unwrap().push(step)
    })
    .unwrap();
    assert_eq!(
        heard.into_inner().unwrap(),
        [
            InspectionStep::Source,
            InspectionStep::Branches,
            InspectionStep::Tasks
        ]
    );
}
