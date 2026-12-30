use gwt_core::{
    test_support::{fixture_git_command, ScopedGwtHome},
    timestamp::UtcTimestamp,
    workspace_projection::{save_workspace_projection, WorkspaceAgentSummary, WorkspaceProjection},
};
use gwt_github::issue_auto_claim::ClaimWork;

use super::*;

fn git(path: &Path, args: &[&str]) {
    let done = fixture_git_command(path).args(args).status().unwrap();
    assert!(done.success(), "{args:?}");
}

fn write(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn commit(root: &Path, files: &[&str], text: &str) {
    for file in files {
        write(root, file, text);
    }
    git(root, &["add", "-A"]);
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
    git(
        root,
        &[&who[..], &["commit", "--quiet", "-m", text]].concat(),
    );
}

fn work(issue: u64, branch: Option<&str>) -> TeamWork {
    TeamWork {
        issue,
        title: format!("title of {issue}"),
        person: Some("mio".into()),
        machine: "mio-mac".into(),
        this_machine: false,
        work: branch.map(|branch| ClaimWork {
            state: "working".into(),
            tool: None,
            branch: Some(branch.into()),
            pull_request: None,
        }),
        renewed_at: "2026-12-25T02:00:00Z".into(),
        claimed_until: "2026-12-25T02:30:00Z".into(),
    }
}

/// FR-046, FR-047: found from the branches alone, also before a commit here
/// and when the other person does not show how far they are.
#[test]
fn the_same_files_and_the_same_issue_are_found_from_what_is_fetched() {
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let place = tempfile::tempdir().unwrap();
    let (origin, here) = (place.path().join("origin"), place.path().join("here"));
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "--quiet", "-b", "develop", "."]);
    commit(&origin, &["src/a.rs", "src/b.rs", "Cargo.lock"], "start");
    git(
        &origin,
        &["checkout", "--quiet", "-b", "work/issue-7-relay"],
    );
    commit(&origin, &["src/a.rs", "src/new.rs", "Cargo.lock"], "mio");
    git(
        &origin,
        &["checkout", "--quiet", "-b", "feature/other", "develop"],
    );
    commit(&origin, &["src/b.rs"], "other");
    git(&origin, &["checkout", "--quiet", "develop"]);
    let from = origin.to_string_lossy().into_owned();
    git(place.path(), &["clone", "--quiet", &from, "here"]);
    git(&here, &["checkout", "--quiet", "-b", "work/issue-9"]);
    // Not committed yet.
    write(&here, "src/a.rs", "ours");
    write(&here, "Cargo.lock", "ours");

    let agree = |branch: &str| {
        let mut projection = WorkspaceProjection::default_for_project(&here);
        let mut agent = WorkspaceAgentSummary::shell_work(
            "window",
            Some(here.clone()),
            Some(branch.into()),
            WorkspaceStatusCategory::Active,
            UtcTimestamp::now(),
        );
        agent.agent_id = "claude".into();
        projection.agents = vec![agent];
        save_workspace_projection(&here, &projection).unwrap();
    };
    agree("work/issue-9");
    // Mio shows no progress; the name of the branch says the Issue.
    let found = find(&here, &[work(7, None), work(8, None)]);
    let [one] = found.as_slice() else {
        panic!("{found:?}");
    };
    assert_eq!(
        (one.issue, one.issue_here, one.same_issue),
        (7, Some(9), false)
    );
    assert_eq!(one.branch.as_deref(), Some("work/issue-7-relay"));
    assert_eq!(one.files, ["src/a.rs"], "a lock file says nothing");
    assert_eq!(one.more_files, 0);

    // The claim names a branch that changes nothing we change.
    assert!(find(&here, &[work(8, Some("feature/other"))]).is_empty());
    assert!(find(&here, &[work(8, Some("--output=x"))]).is_empty());
    // The same Issue counts without a common file, and before a push.
    let same = find(&here, &[work(9, None)]);
    assert!(same[0].same_issue && same[0].files.is_empty(), "{same:?}");
    // What runs on this computer meets nobody.
    let mine = TeamWork {
        this_machine: true,
        ..work(7, None)
    };
    assert!(find(&here, &[mine]).is_empty());
}
