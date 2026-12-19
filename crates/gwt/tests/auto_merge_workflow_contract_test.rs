//! Issue #8630: CI owns auto-merge for every eligible PR.

use gwt_core::process::{resolved_command, ProcessPlanRequest};
use serde_yaml::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

const WORKFLOW: &str = ".github/workflows/auto-merge.yml";

/// Stub `gh`: logs every invocation, answers `issue view` from the
/// `STUB_ISSUE_*` variables, and accepts everything else.
const GH_STUB: &str = r#"#!/bin/sh
echo "$*" >> "$STUB_GH_LOG"
if [ "$1" = "issue" ]; then
  if [ "$STUB_ISSUE_EXIT" != "0" ]; then
    echo "HTTP 502: Bad Gateway" >&2
    exit "$STUB_ISSUE_EXIT"
  fi
  printf '%s' "$STUB_ISSUE_LABELS"
fi
"#;

struct Run {
    succeeded: bool,
    gh_calls: Vec<String>,
}

fn arm_script() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(WORKFLOW);
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let workflow: Value = serde_yaml::from_str(&text).expect("auto-merge.yml must parse");
    let trigger = &workflow["on"]["pull_request_target"];
    assert_eq!(
        trigger["branches"],
        serde_yaml::to_value(["main", "develop"]).unwrap()
    );
    assert!(trigger["types"]
        .as_sequence()
        .unwrap()
        .iter()
        .any(|event| event.as_str() == Some("opened")));
    let condition = workflow["jobs"]["auto-merge"]["if"].as_str().unwrap();
    assert_eq!(
        condition.split_whitespace().collect::<Vec<_>>().join(" "),
        "github.event.pull_request.draft == false && (github.event.pull_request.user.login == 'akiojin' || github.event.pull_request.user.login == 'dependabot[bot]')"
    );
    let steps = workflow["jobs"]["auto-merge"]["steps"]
        .as_sequence()
        .expect("auto-merge job must declare steps");
    assert_eq!(steps.len(), 1, "the arm decision must stay in one step");
    assert!(steps[0].get("if").is_none());
    assert!(steps[0]["env"].get("HEAD_REF").is_none());
    steps[0]["run"]
        .as_str()
        .expect("the arm step must be a run script")
        .to_string()
}

/// Runs the arm step the way the runner does (`bash -e`) for a PR whose head
/// is `head_ref`, with Issue reads answered by `issue_labels`
/// (`Err(code)` = the read fails with that exit code).
fn run_arm_step(head_ref: &str, issue_labels: Result<&str, i32>) -> Run {
    let dir = tempfile::tempdir().expect("tempdir");
    let gh = dir.path().join("gh");
    fs::write(&gh, GH_STUB).expect("write gh stub");
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).expect("chmod gh stub");
    let script = dir.path().join("step.sh");
    fs::write(&script, arm_script()).expect("write step script");
    let log = dir.path().join("gh.log");

    let path = format!(
        "{}:{}",
        dir.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let status = resolved_command(ProcessPlanRequest::new("bash"))
        .expect("resolve bash")
        .arg("-e")
        .arg(&script)
        .env("PATH", path)
        .env("GH_TOKEN", "stub-token")
        .env("PR_NUMBER", "7")
        .env("REPO", "akiojin/gwt")
        .env("HEAD_REF", head_ref)
        .env("BASE_REF", "develop")
        .env("STUB_GH_LOG", &log)
        .env(
            "STUB_ISSUE_EXIT",
            issue_labels.err().unwrap_or(0).to_string(),
        )
        .env("STUB_ISSUE_LABELS", issue_labels.unwrap_or_default())
        .status()
        .expect("run the arm step under bash");

    Run {
        succeeded: status.success(),
        gh_calls: fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect(),
    }
}

#[test]
fn eligible_prs_are_armed_once_without_reading_the_issue() {
    for (head, labels) in [
        ("work/issue-42", Ok("bug\nAuto-Merge\n")),
        ("work/issue-42", Ok("")),
        ("work/issue-42", Err(1)),
        ("develop", Ok("auto-merge\n")),
        ("dependabot/cargo/serde-1.0.0", Ok("auto-merge\n")),
    ] {
        let run = run_arm_step(head, labels);
        assert!(run.succeeded, "{head}: {:?}", run.gh_calls);
        assert_eq!(
            run.gh_calls,
            ["pr merge 7 --auto --merge --repo akiojin/gwt"],
            "{head}"
        );
    }
}
