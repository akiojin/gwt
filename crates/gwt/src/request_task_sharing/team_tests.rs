use gwt_github::{
    client::CommentOrigin,
    issue_auto_claim::{render_claim_comment, renew_claim_with_work_mutation},
    issue_auto_claim::{ClaimComment, ClaimStatus},
    CommentId, FakeIssueClient, IssueSnapshot, UpdatedAt,
};

use super::*;

fn at(text: &str) -> UtcTimestamp {
    text.parse().unwrap()
}

fn claim(issue: u64, owner: &str) -> ClaimComment {
    ClaimComment {
        comment_id: None,
        claim_id: format!("claim-{issue}"),
        owner: owner.to_string(),
        issue_number: issue,
        status: ClaimStatus::Active,
        heartbeat_at: "2026-12-25T01:00:00Z".to_string(),
        expires_at: "2026-12-25T01:30:00Z".to_string(),
        launched_work_id: None,
    }
}

fn issue(number: u64, claim: &ClaimComment, login: &str, association: &str) -> IssueSnapshot {
    IssueSnapshot {
        number: IssueNumber(number),
        author_login: None,
        title: format!("title of {number}"),
        body: String::new(),
        labels: Vec::new(),
        state: IssueState::Open,
        updated_at: UpdatedAt::new("t1"),
        comments: vec![CommentSnapshot {
            id: CommentId(number * 10),
            body: render_claim_comment(claim),
            updated_at: UpdatedAt::new("t1"),
            origin: CommentOrigin::from_json(&serde_json::json!({
                "createdAt": "2026-12-25T01:00:00Z",
                "authorAssociation": association,
                "author": {"login": login, "__typename": "User"},
            })),
        }],
    }
}

fn working(branch: &str) -> ClaimWork {
    ClaimWork {
        state: "working".into(),
        tool: Some("claude-code".into()),
        branch: Some(branch.into()),
        pull_request: Some(12),
    }
}

#[test]
fn a_team_sees_who_works_on_what_from_github_alone() {
    let home = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let cache = Cache::new(home.path().join("issues"));
    let client = FakeIssueClient::new();
    for snapshot in [
        issue(7, &claim(7, "pc-aabbccdd11223344:gwt:11"), "mio", "COLLABORATOR"),
        issue(8, &claim(8, "sota-desk:sota:12"), "sota", "MEMBER"),
        // Anyone can write a comment that looks like a claim.
        issue(9, &claim(9, "elsewhere:guest:13"), "guest", "NONE"),
    ] {
        cache.write_snapshot(&snapshot).unwrap();
        client.seed(snapshot);
    }
    // Mio shares how far the work is; the copy here is older than that.
    renew_claim_with_work_mutation(
        &client,
        IssueNumber(7),
        "claim-7",
        "pc-aabbccdd11223344:gwt:11",
        "2026-12-25T01:20:00Z",
        "2026-12-25T01:50:00Z",
        Some(&working("work/issue-7")),
    )
    .unwrap();

    let view = read(&cache, &client, at("2026-12-25T01:25:00Z")).unwrap();
    assert!(view.not_fresh.is_empty(), "{view:?}");
    let shown: Vec<_> = view
        .work
        .iter()
        .map(|work| {
            (
                work.issue,
                work.person.as_deref(),
                work.machine.as_str(),
                work.this_machine,
                work.work.as_ref(),
            )
        })
        .collect();
    let mio = working("work/issue-7");
    assert_eq!(
        shown,
        [
            (7, Some("mio"), "Computer 3344", false, Some(&mio)),
            (8, Some("sota"), "sota-desk", false, None),
        ]
    );
    assert_eq!(view.work[0].renewed_at, "2026-12-25T01:20:00Z");

    // Sota's claim ran out; Mio's was renewed.
    let view = read(&cache, &client, at("2026-12-25T01:40:00Z")).unwrap();
    assert_eq!(view.work.len(), 1);
    assert_eq!(view.work[0].issue, 7);
}

#[test]
fn a_running_claim_says_how_far_it_is_only_when_the_person_shares_it() {
    let project = tempfile::tempdir().unwrap();
    let monitor = SchedulerState::with_prefs(
        crate::SchedulerConfig::default(),
        crate::SchedulerPrefs::default(),
    );
    let share = |on| gwt_config::TeamConfig { share_progress: on };
    observe(project.path(), &share(true), &monitor);
    assert_eq!(progress(project.path(), "claim-7"), None);
    RUNNING
        .lock()
        .unwrap()
        .get_mut(project.path())
        .unwrap()
        .insert("claim-7".into(), working("work/issue-7"));
    let said = progress(project.path(), "claim-7").unwrap();
    assert_eq!(said.state, "working");
    // No agent of this machine is on that branch.
    assert_eq!(said.tool, None);

    observe(project.path(), &share(false), &monitor);
    assert_eq!(progress(project.path(), "claim-7"), None);
}

#[test]
fn offered_work_is_listed_until_the_offer_ends() {
    let home = tempfile::tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let cache = Cache::new(home.path().join("issues"));
    let client = FakeIssueClient::new();
    let mut offered = issue(7, &claim(7, "x:y:1"), "mio", "OWNER");
    offered.comments.clear();
    client.seed(offered);
    client.sign_in("mio");
    let now = at("2026-12-25T01:10:00Z");
    let hand_over = TeamAction::HandOver {
        to: "sota".into(),
        branch: None,
    };
    act(home.path(), &client, 7, &hand_over, record::Role::Pm, now).unwrap();
    let again = act(home.path(), &client, 7, &hand_over, record::Role::Pm, now).unwrap_err();
    assert!(again.contains("already offered to sota"), "{again}");

    let listed = || {
        let Ok(FetchResult::Updated(snapshot)) = client.fetch(IssueNumber(7), None) else {
            panic!("the Issue is there");
        };
        cache.write_snapshot(&snapshot).unwrap();
        read(&cache, &client, now).unwrap()
    };
    let view = listed();
    assert!(view.work.is_empty());
    let [offer] = view.hand_overs.as_slice() else {
        panic!("{view:?}");
    };
    assert_eq!(offer.to, "sota");
    assert_eq!(offer.from.as_deref(), Some("mio"));
    assert!(offer.from_this_machine);
    assert_eq!(offer.to_this_person, Some(false));
    assert_eq!(offer.reserved_until, "2026-12-26T01:10:00Z");
    // GitHub reads an account in any spelling. The App's name is nobody's.
    client.sign_in("Sota");
    assert_eq!(listed().hand_overs[0].to_this_person, Some(true));
    client.sign_in("gwt-app[bot]");
    assert_eq!(listed().hand_overs[0].to_this_person, None);
    client.sign_in("mio");

    act(
        home.path(),
        &client,
        7,
        &TeamAction::Withdraw {},
        record::Role::Pm,
        now,
    )
    .unwrap();
    assert!(listed().hand_overs.is_empty());
    let mut acts: Vec<_> = record::read(home.path(), &|_| None)
        .unwrap()
        .into_iter()
        .map(|entry| (entry.act, entry.issue, entry.with))
        .collect();
    acts.sort_by_key(|(act, ..)| *act == Act::Withdrawn);
    assert_eq!(
        acts,
        [
            (Act::Offered, Some(7), Some("sota".to_string())),
            (Act::Withdrawn, Some(7), None)
        ]
    );
}
