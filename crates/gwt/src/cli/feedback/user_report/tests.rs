use super::*;
use gwt_github::{
    client::fake::{FakeIssueClient, OwnerRepositoryFaultTiming, OwnerRepositoryOperation},
    IssueNumber,
};

/// One project with its own gwt home. Nothing here reaches GitHub.
struct Project {
    root: tempfile::TempDir,
    _home: tempfile::TempDir,
    _scope: gwt_core::test_support::ScopedGwtHome,
    _lock: gwt_core::test_support::EnvLockGuard,
    client: FakeIssueClient,
}

impl Project {
    fn new(origin: &str) -> Self {
        let lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let scope = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join(".git")).unwrap();
        std::fs::write(
            root.path().join(".git/config"),
            format!("[remote \"origin\"]\nurl = {origin}\n"),
        )
        .unwrap();
        Self {
            root,
            _home: home,
            _scope: scope,
            _lock: lock,
            client: FakeIssueClient::new(),
        }
    }

    fn foreign() -> Self {
        Self::new("https://github.com/acme/private-app.git")
    }

    fn ask(&self, request: BugReportRequest) -> BugReportReply {
        answer_with(self.root.path(), request, |_| Ok(&self.client))
    }

    fn store(&self) -> FeedbackStore {
        FeedbackStore::new(
            gwt_core::paths::gwt_project_dir_for_repo_path(self.root.path()).join("feedback"),
        )
    }

    fn preview(&self, draft: &BugReportDraft) -> PublicText {
        match self.ask(BugReportRequest::Preview {
            draft: draft.clone(),
        }) {
            BugReportReply::Preview { text, changed } => {
                assert!(!changed);
                text
            }
            other => panic!("expected a preview, got {other:?}"),
        }
    }

    fn send(&self, draft: BugReportDraft, digest: &str) -> BugReportReply {
        self.ask(BugReportRequest::Send {
            draft,
            digest: digest.into(),
        })
    }

    /// Reviews and sends one report; returns its history row.
    fn report(&self, text: &str) -> BugReportSummary {
        let mut draft = draft(text);
        let preview = self.preview(&draft);
        draft.report_id = Some(preview.report_id.clone());
        row(self.send(draft, &preview.digest), &preview.report_id)
    }

    fn published(&self, number: u64) -> RepositoryIssue {
        self.client
            .fetch_issue(
                &RepositoryIdentity::gwt_upstream(),
                IssueNumber(number),
                &upstream_deadline(),
            )
            .unwrap()
    }
}

fn draft(text: &str) -> BugReportDraft {
    BugReportDraft {
        text: text.into(),
        ..Default::default()
    }
}

fn row(reply: BugReportReply, id: &str) -> BugReportSummary {
    let (BugReportReply::Finished { reports, .. } | BugReportReply::Opened { reports, .. }) = reply
    else {
        panic!("expected a history, got {reply:?}")
    };
    reports.into_iter().find(|report| report.id == id).unwrap()
}

fn reason(reply: BugReportReply) -> String {
    match reply {
        BugReportReply::Failed { reason } => reason,
        other => panic!("expected a failure, got {other:?}"),
    }
}

// AC-1, AC-2, AC-3
#[test]
fn the_text_a_person_reviewed_is_the_issue_that_is_published() {
    let project = Project::foreign();
    let mut draft = draft(&format!(
        "The list of private-app stays empty\nToken ghp_{} in {}/src/main.rs",
        "a1B2".repeat(10),
        project.root.path().display()
    ));
    draft.error_message = Some("openpty: Device not configured".into());
    let preview = project.preview(&draft);
    assert_eq!(project.client.owner_mutation_count(), 0);
    assert!(
        project.store().list(10).unwrap().is_empty(),
        "a preview stores nothing"
    );
    let public = format!("{}\n{}", preview.title, preview.body);
    for hidden in ["private-app", "ghp_", "src/main.rs"] {
        assert!(!public.contains(hidden), "the preview exposed {hidden}");
    }
    assert!(public.contains("openpty: Device not configured"));
    assert!(preview.removed.contains(&"credentials"));
    assert!(!preview.unreadable);

    draft.report_id = Some(preview.report_id.clone());
    let sent = row(
        project.send(draft.clone(), &preview.digest),
        &preview.report_id,
    );
    assert_eq!(
        (sent.state, sent.author),
        (ReportState::Sent, ReportAuthor::User)
    );
    let issue = project.published(sent.issue_number.unwrap());
    assert_eq!((issue.title, issue.body), (preview.title, preview.body));

    // AC-7: the same number is never published twice.
    let again = row(project.send(draft, &preview.digest), &preview.report_id);
    assert_eq!(again.issue_number, sent.issue_number);
    assert_eq!(project.client.owner_mutation_count(), 1);
}

// AC-5
#[test]
fn a_text_that_differs_from_the_reviewed_one_is_shown_instead_of_sent() {
    let project = Project::foreign();
    let mut draft = draft("First wording");
    let reviewed = project.preview(&draft);
    draft.report_id = Some(reviewed.report_id);
    draft.text = "Second wording".into();
    match project.send(draft, &reviewed.digest) {
        BugReportReply::Preview { text, changed } => {
            assert!(changed);
            assert_eq!(text.title, "Second wording");
        }
        other => panic!("expected the new text, got {other:?}"),
    }
    assert_eq!(project.client.owner_mutation_count(), 0);
    assert!(project.store().list(10).unwrap().is_empty());
}

// AC-6, FR-008: neither Autonomous mode nor the gwt repository changes what a
// person's own report says or skips their press.
#[test]
fn autonomous_mode_does_not_turn_a_written_report_into_an_automatic_one() {
    let project = Project::new("https://github.com/akiojin/gwt.git");
    crate::save_scheduler_prefs(
        &crate::scheduler_prefs_path_for_repo_path(project.root.path()),
        &crate::SchedulerPrefs {
            autonomous_mode: true,
            ..Default::default()
        },
    )
    .unwrap();
    let sent = project.report("The board does not scroll");
    assert_eq!(
        (sent.state, sent.author),
        (ReportState::Sent, ReportAuthor::User)
    );
    let issue = project.published(sent.issue_number.unwrap());
    assert!(issue.body.contains("The board does not scroll"));
    match project.ask(BugReportRequest::Open) {
        BugReportReply::Opened { automatic, .. } => assert_eq!(automatic, Some(true)),
        other => panic!("{other:?}"),
    }
}

// AC-10
#[test]
fn a_report_that_did_not_leave_is_kept_and_sent_again_only_after_review() {
    let project = Project::foreign();
    project.client.fail_next_owner_operation(
        OwnerRepositoryOperation::CreateIssue,
        OwnerRepositoryFaultTiming::BeforeSubmit,
        ApiError::Network("offline".into()),
    );
    let kept = project.report("The list stays empty");
    assert_eq!(kept.state, ReportState::NotSent);
    assert!(kept.reason.unwrap().contains("offline"));
    let text = match project.ask(BugReportRequest::Show {
        report_id: kept.id.clone(),
    }) {
        BugReportReply::Report {
            text,
            can_send: true,
            changed: false,
        } => text,
        other => panic!("{other:?}"),
    };
    assert!(text.body.contains("The list stays empty"));
    match project.ask(BugReportRequest::Resend {
        report_id: kept.id.clone(),
        digest: "another text".into(),
    }) {
        BugReportReply::Report { changed: true, .. } => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(project.client.owner_mutation_count(), 0);
    let sent = row(
        project.ask(BugReportRequest::Resend {
            report_id: kept.id.clone(),
            digest: text.digest.clone(),
        }),
        &kept.id,
    );
    assert_eq!(sent.state, ReportState::Sent);
    assert_eq!(
        project.published(sent.issue_number.unwrap()).body,
        text.body
    );
    assert_eq!(
        reason(project.ask(BugReportRequest::Resend {
            report_id: kept.id,
            digest: text.digest,
        })),
        "This report cannot be sent again."
    );
    assert_eq!(project.client.owner_mutation_count(), 1);
}

// AC-9: checking reads GitHub and never writes to it.
#[test]
fn an_unknown_arrival_is_checked_before_it_can_be_sent_again() {
    let project = Project::foreign();
    project.client.fail_next_owner_operation(
        OwnerRepositoryOperation::CreateIssue,
        OwnerRepositoryFaultTiming::AfterSubmit,
        ApiError::Network("connection lost".into()),
    );
    let arrived = project.report("The list stays empty");
    assert_eq!(arrived.state, ReportState::Uncertain);
    let digest = match project.ask(BugReportRequest::Show {
        report_id: arrived.id.clone(),
    }) {
        BugReportReply::Report {
            text,
            can_send: false,
            ..
        } => text.digest,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        reason(project.ask(BugReportRequest::Resend {
            report_id: arrived.id.clone(),
            digest,
        })),
        "This report cannot be sent again."
    );
    let writes = project.client.owner_mutation_count();
    project.client.fail_next_owner_operation(
        OwnerRepositoryOperation::ListIssues,
        OwnerRepositoryFaultTiming::BeforeSubmit,
        ApiError::Network("offline".into()),
    );
    let check = || {
        project.ask(BugReportRequest::Check {
            report_id: arrived.id.clone(),
        })
    };
    assert!(reason(check()).contains("could not check"));
    assert_eq!(
        row(project.ask(BugReportRequest::Open), &arrived.id).state,
        ReportState::Uncertain
    );
    let found = row(check(), &arrived.id);
    assert_eq!(found.state, ReportState::Sent);
    assert!(found.issue_number.is_some());

    // The second report never arrived: gwt stopped while it was sending.
    let mut lost = FeedbackRecord::written_by_user(
        uuid::Uuid::new_v4().to_string(),
        FeedbackInput {
            title: String::new(),
            kind: FeedbackKind::Bug,
            operation: "gui.bug_report".into(),
            refusal: String::new(),
            reproduction: "Another problem altogether".into(),
            workaround: None,
            body: String::new(),
            error_record_id: None,
            labels: vec![],
        },
        light_context(project.root.path()),
        UtcTimestamp::now(),
    );
    lost.state = FeedbackState::Sending;
    project.store().save(&lost).unwrap();
    assert_eq!(
        row(project.ask(BugReportRequest::Open), &lost.id).state,
        ReportState::Uncertain
    );
    let missing = row(
        project.ask(BugReportRequest::Check {
            report_id: lost.id.clone(),
        }),
        &lost.id,
    );
    assert_eq!(missing.state, ReportState::NotSent);
    assert!(missing.reason.unwrap().contains("safe to send it again"));
    assert_eq!(project.client.owner_mutation_count(), writes);
}

// AC-8
#[test]
fn the_history_tells_who_wrote_each_report() {
    let project = Project::foreign();
    let mine = project.report("The list stays empty");
    let store = project.store();
    let (agent, _) = store
        .submit(
            FeedbackInput {
                title: "Hook failed".into(),
                kind: FeedbackKind::Bug,
                operation: "hook.health".into(),
                refusal: "exact refusal".into(),
                reproduction: "unconfirmed".into(),
                workaround: None,
                body: String::new(),
                error_record_id: None,
                labels: vec![],
            },
            light_context(project.root.path()),
            UtcTimestamp::now(),
        )
        .unwrap();
    let (automatic, _) = store
        .submit_auto_withheld(
            SafeAutoReport::current(KnownOperation::Search),
            UtcTimestamp::now(),
            AutoReason::AuthUnavailable,
        )
        .unwrap();
    let open = || project.ask(BugReportRequest::Open);
    assert_eq!(row(open(), &mine.id).author, ReportAuthor::User);
    let agent_row = row(open(), &agent.id);
    assert_eq!(
        (agent_row.author, agent_row.state),
        (ReportAuthor::Agent, ReportState::Waiting)
    );
    assert!(matches!(
        project.ask(BugReportRequest::Show {
            report_id: agent.id
        }),
        BugReportReply::Report {
            can_send: false,
            ..
        }
    ));
    let id = automatic.snapshot.id();
    let automatic_row = row(open(), &id);
    assert_eq!(automatic_row.author, ReportAuthor::Automatic);
    assert!(automatic_row.reason.unwrap().contains("GH_TOKEN"));
    assert!(matches!(
        project.ask(BugReportRequest::Show { report_id: id }),
        BugReportReply::Report {
            can_send: false,
            ..
        }
    ));
}

#[test]
fn only_this_projects_newest_error_is_offered() {
    let project = Project::foreign();
    let record = |message: &str, root: &Path| {
        gwt_core::error_ledger::record(gwt_core::error_ledger::ErrorRecord::new(
            gwt_core::error_ledger::ErrorKind::OperationRefusal,
            message,
            gwt_core::error_ledger::ErrorTarget {
                project_root: Some(root.display().to_string()),
                ..Default::default()
            },
        ))
        .unwrap()
    };
    record("older failure", project.root.path());
    let newest = record("newest failure", project.root.path());
    let foreign = record("another project's failure", Path::new("/elsewhere"));
    let offered = match project.ask(BugReportRequest::Open) {
        BugReportReply::Opened { last_error, .. } => last_error.unwrap(),
        other => panic!("{other:?}"),
    };
    assert_eq!(offered.record_id, newest.id);
    let mut draft = draft("It stopped");
    draft.error_record_id = Some(newest.id);
    assert_eq!(project.preview(&draft).error, newest.message);
    draft.error_record_id = Some(foreign.id);
    assert!(
        reason(project.ask(BugReportRequest::Preview { draft })).contains("no longer available")
    );
}

#[test]
fn an_empty_or_oversized_report_is_refused_before_it_is_stored() {
    let project = Project::foreign();
    for (text, expected) in [
        ("  \n ".to_owned(), "Write what happened first."),
        ("a".repeat(BODY_LIMIT + 1), "Shorten what happened."),
    ] {
        assert!(reason(project.send(draft(&text), "")).contains(expected));
    }
    let mut forged = draft("text");
    forged.report_id = Some("../../escape".into());
    assert!(reason(project.send(forged, "")).contains("unusable number"));
    assert!(project.store().list(10).unwrap().is_empty());
}

// FR-008: the gwt repository sends agents' reports without asking, so an agent
// there must not be able to send a person's report for them.
#[test]
fn an_agent_can_read_but_not_send_a_persons_report() {
    let project = Project::new("https://github.com/akiojin/gwt.git");
    project.client.fail_next_owner_operation(
        OwnerRepositoryOperation::CreateIssue,
        OwnerRepositoryFaultTiming::BeforeSubmit,
        ApiError::Network("offline".into()),
    );
    let kept = project.report("The list stays empty");
    let mut env = super::super::super::TestEnv::new(project.root.path().join("cache"));
    env.repo_path = project.root.path().to_path_buf();
    let mut out = String::new();
    for command in [
        FeedbackCommand::Retry {
            id: kept.id.clone(),
        },
        FeedbackCommand::Process {
            id: kept.id.clone(),
        },
    ] {
        let error = run(&mut env, command, &mut out).unwrap_err().to_string();
        assert!(error.contains("only they can send it"), "{error}");
    }
    run(&mut env, FeedbackCommand::Status { id: kept.id }, &mut out).unwrap();
    assert!(out.contains("\"failed\""));
    assert_eq!(env.client.owner_mutation_count(), 0);
}

// FR-017: asking reads GitHub once and never writes to it.
#[test]
fn a_report_that_arrived_says_what_became_of_it_when_asked() {
    let project = Project::foreign();
    let upstream = RepositoryIdentity::gwt_upstream();
    let sent = project.report("The list stays empty");
    assert_eq!(sent.outcome, None);
    let number = sent.issue_number.unwrap();
    let writes = project.client.owner_mutation_count();
    let follow = || {
        row(
            project.ask(BugReportRequest::Follow {
                report_id: sent.id.clone(),
            }),
            &sent.id,
        )
        .outcome
        .unwrap()
    };
    let says = |comments: &[(&str, String)]| {
        let comments = comments.iter().enumerate();
        let comments = comments.map(|(index, (author, body))| RepositoryComment {
            id: gwt_github::CommentId(9_000 + index as u64),
            body: body.clone(),
            updated_at: gwt_github::UpdatedAt::new("2026-12-26T00:00:00Z"),
            author_login: Some((*author).into()),
            author_type: None,
            author_association: None,
        });
        let number = IssueNumber(number);
        project
            .client
            .seed_repository_comments(&upstream, number, comments.collect());
    };
    let owner = |state| {
        let mut issue = project.published(number);
        issue.number = IssueNumber(7001);
        issue.state = state;
        project.client.seed_repository_issue(issue);
    };
    let linked = format!("<!-- gwt-feedback-owner:{number}:7001 -->\nLinked.");
    let released = |tag: &str| format!("<!-- gwt-feedback-release:{number}:7001:{tag} -->\nOut.");

    assert_eq!(follow().found.stage, FeedbackStage::Open);
    // A marker that anyone else wrote says nothing.
    says(&[
        ("reporter", released("v0.0.1")),
        ("reporter", linked.clone()),
    ]);
    assert_eq!(follow().found.stage, FeedbackStage::Open);
    says(&[("akiojin", linked.clone())]);
    owner(IssueState::Open);
    let found = follow().found;
    assert_eq!(
        (found.stage, found.owner),
        (FeedbackStage::Working, Some(7001))
    );
    owner(IssueState::Closed);
    assert_eq!(follow().found.stage, FeedbackStage::Finished);

    let bot = "github-actions[bot]";
    says(&[("akiojin", linked.clone()), (bot, released("v0.0.1"))]);
    let outcome = follow();
    assert_eq!(outcome.found.stage, FeedbackStage::Released);
    assert_eq!(outcome.found.version.as_deref(), Some("0.0.1"));
    assert!(outcome.installed);
    says(&[(bot, released("v9999.0.0")), (bot, released("v0.0.1"))]);
    let outcome = follow();
    assert_eq!(outcome.found.version.as_deref(), Some("9999.0.0"));
    assert!(!outcome.installed);

    // A read that fails keeps the last answer, and the history shows it again.
    project.client.fail_next_owner_operation(
        OwnerRepositoryOperation::ListComments,
        OwnerRepositoryFaultTiming::BeforeSubmit,
        ApiError::Network("offline".into()),
    );
    assert!(reason(project.ask(BugReportRequest::Follow {
        report_id: sent.id.clone()
    }))
    .contains("could not read what became"));
    assert_eq!(
        row(project.ask(BugReportRequest::Open), &sent.id).outcome,
        Some(outcome)
    );
    assert_eq!(project.client.owner_mutation_count(), writes);
}

#[test]
fn a_report_that_did_not_arrive_has_no_outcome() {
    let project = Project::foreign();
    project.client.fail_next_owner_operation(
        OwnerRepositoryOperation::CreateIssue,
        OwnerRepositoryFaultTiming::BeforeSubmit,
        ApiError::Network("offline".into()),
    );
    let kept = project.report("The list stays empty");
    let asked = project.ask(BugReportRequest::Follow { report_id: kept.id });
    assert_eq!(reason(asked), "This report has not reached GitHub.");
}
