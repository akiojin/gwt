use super::*;
use crate::test_support::ScopedGwtHome;
use serde_json::json;

fn submission(request: &str, revision: u64) -> Submission {
    serde_json::from_value(json!({
        "schema_version": 1, "request_id": request,
        "events": [{
            "episode_id": "incident-1", "event_id": "worker", "expected_revision": revision,
            "kind": "blocker", "state": {"status":"waiting", "severity":"routine", "impact":"project"},
            "summary": {"result":"Waiting for a worker", "owner":"Assigned agent", "next_action":"Retry when available"},
            "details": "Original failure remains unresolved.", "refs": ["Issue #3431"]
        }]
    })).unwrap()
}

#[test]
fn structured_reports_preserve_details_and_replay_suppress_or_report_material_changes() {
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let repo = home.path().join("repo");
    let mut first = submission("first", 0);
    first.events[0].details = "詳しい調査結果。".repeat(2200);
    let receipt = post_submission(&repo, &first).unwrap();
    assert_eq!(receipt.reports.len(), 1);
    assert_eq!(receipt.decisions[0].revision, 1);
    assert_eq!(
        receipt.reports[0].structured.as_ref().unwrap().details,
        first.events[0].details
    );
    assert!(receipt.reports[0].body.lines().count() <= 6);
    assert_eq!(
        post_submission(&repo, &first).unwrap(),
        receipt,
        "lost response retry"
    );
    let mut tick = submission("next-tick", 1);
    tick.events[0].summary.result = "Reworded observation".into();
    tick.events[0].observed_at = Some(UtcTimestamp::now());
    assert!(post_submission(&repo, &tick).unwrap().reports.is_empty());
    assert_eq!(load_reports(&repo).unwrap().len(), 1);
    tick.request_id = "fatal".into();
    tick.events[0].state.severity = ReportSeverity::Fatal;
    let fatal = post_submission(&repo, &tick).unwrap();
    assert_eq!(fatal.reports.len(), 1);
    assert_eq!(fatal.decisions[0].reason, PostingReason::Immediate);
    assert_eq!(
        post_submission(&repo, &first).unwrap(),
        receipt,
        "retry precedes revision check"
    );
    assert!(post_submission(&repo, &submission("stale", 1)).is_err());
    first.events[0].details.push_str("changed");
    assert!(
        post_submission(&repo, &first).is_err(),
        "same request cannot change payload"
    );
    let mut resolved = submission("resolved", 2);
    resolved.events[0].state.status = ReportStatus::Resolved;
    assert_eq!(post_submission(&repo, &resolved).unwrap().reports.len(), 1);
    let recurrence = submission("recurrence", 3);
    assert_eq!(
        post_submission(&repo, &recurrence).unwrap().reports.len(),
        1
    );
    let mut episode = submission("new-episode", 0);
    episode.events[0].episode_id = "incident-2".into();
    assert_eq!(post_submission(&repo, &episode).unwrap().reports.len(), 1);
    assert_eq!(
        post_submission(&home.path().join("other-project"), &submission("first", 0))
            .unwrap()
            .reports
            .len(),
        1
    );
    assert_eq!(load_report_journal(&repo).unwrap().receipts.len(), 6);
}

#[test]
fn structured_batch_emits_urgent_first_and_one_routine_digest() {
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let repo = home.path().join("repo");
    let mut input = submission("batch", 0);
    let mut second = input.events[0].clone();
    second.event_id = "second".into();
    input.events.push(second.clone());
    second.event_id = "fatal".into();
    second.state.severity = ReportSeverity::Fatal;
    input.events.push(second);
    assert!(
        post_submission(&repo, &input).is_err(),
        "multiple routine events require a short authored digest"
    );
    input.digest = Some(ReportSummary {
        result: "Two workers waiting".into(),
        ..Default::default()
    });
    let receipt = post_submission(&repo, &input).unwrap();
    assert_eq!(receipt.reports.len(), 2);
    assert_eq!(receipt.decisions[2].reason, PostingReason::Immediate);
    assert_eq!(receipt.reports[1].body, "Two workers waiting");
    assert_eq!(
        receipt.reports[1]
            .structured
            .as_ref()
            .unwrap()
            .details
            .matches("Original failure")
            .count(),
        2
    );
    assert_eq!(load_reports(&repo).unwrap(), receipt.reports);
}

#[test]
fn structured_journal_preserves_legacy_and_refuses_old_readers_or_torn_unknown_rows() {
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let repo = home.path().join("repo");
    let legacy = post_report(&repo, PmReportKind::Progress, "Legacy detail", None).unwrap();
    let before = fs::read(reports_path(&repo)).unwrap();
    let receipt = post_submission(&repo, &submission("first", 0)).unwrap();
    let bytes = fs::read(reports_path(&repo)).unwrap();
    assert!(bytes.starts_with(&before));
    let last = std::str::from_utf8(&bytes[before.len()..]).unwrap();
    assert!(
        serde_json::from_str::<PmReport>(last).is_err(),
        "old reader must fail closed"
    );
    assert_eq!(
        load_reports(&repo).unwrap(),
        vec![legacy, receipt.reports[0].clone()]
    );
    for corrupt in ["{\n", "{\"journal_schema\":99}\n", "{\"journal_schema\":2}\n", "{\"id\":\"one\",\"id\":\"two\",\"kind\":\"progress\",\"body\":\"duplicate key\",\"created_at\":\"2026-11-02T00:00:00Z\"}\n"] {
        fs::write(reports_path(&repo), [&bytes, corrupt.as_bytes()].concat()).unwrap();
        assert!(load_reports(&repo).is_err());
        assert!(post_submission(&repo, &submission("second", 1)).is_err());
        assert_eq!(
            fs::read(reports_path(&repo)).unwrap(),
            [&bytes, corrupt.as_bytes()].concat()
        );
    }
    // A last line without its end was never answered: it is shown as unreadable
    // and the next submission goes on.
    fs::write(reports_path(&repo), [&bytes[..], &b"{"[..]].concat()).unwrap();
    let journal = load_report_journal(&repo).unwrap();
    assert_eq!(
        journal.unreadable,
        [UnreadableLine {
            line: 3,
            reason: UnreadableReason::Unfinished,
            depends_on: None,
        }]
    );
    post_submission(&repo, &submission("second", 1)).unwrap();
    let journal = load_report_journal(&repo).unwrap();
    assert!(journal.unreadable.is_empty());
    assert_eq!(journal.receipts.len(), 2);
    for phase in ["hash", "receipt"] {
        let mut entry: serde_json::Value = serde_json::from_str(last).unwrap();
        if phase == "hash" {
            entry["payload_sha256"] = json!("0".repeat(64));
        } else {
            let mut payload: serde_json::Value =
                serde_json::from_str(entry["payload"].as_str().unwrap()).unwrap();
            payload["receipt"]["decisions"][0]["revision"] = json!(9);
            let payload = serde_json::to_string(&payload).unwrap();
            entry["payload_sha256"] = json!(crate::pm_authorization::digest(payload.as_bytes()));
            entry["payload"] = json!(payload);
        }
        let damaged = [before.clone(), format!("{}\n", entry).into_bytes()].concat();
        fs::write(reports_path(&repo), &damaged).unwrap();
        if phase == "hash" {
            // Issue #8602 (ruling 54): a digest mismatch is skipped visibly and
            // its bytes stay in the journal.
            let journal = load_report_journal(&repo).unwrap();
            assert_eq!(journal.unreadable.len(), 1, "{phase}");
            assert_eq!(
                journal.unreadable[0].reason,
                UnreadableReason::DigestMismatch
            );
            assert_eq!(fs::read(reports_path(&repo)).unwrap(), damaged);
            continue;
        }
        assert!(load_reports(&repo).is_err(), "{phase}");
        assert!(
            post_submission(&repo, &submission("second", 1)).is_err(),
            "{phase}"
        );
        assert_eq!(fs::read(reports_path(&repo)).unwrap(), damaged);
    }
}

#[test]
fn structured_concurrent_retries_publish_one_card_and_revision_conflicts_do_not_append() {
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let repo = home.path().join("repo");
    let barrier = std::sync::Barrier::new(2);
    let receipts = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..2)
            .map(|_| {
                scope.spawn(|| {
                    let _thread_home = ScopedGwtHome::set(home.path());
                    barrier.wait();
                    post_submission(&repo, &submission("same-request", 0)).unwrap()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(receipts[0], receipts[1]);
    assert_eq!(load_report_journal(&repo).unwrap().receipts.len(), 1);
    let results = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..2)
            .map(|n| {
                let mut input = submission(&format!("request-{n}"), 1);
                input.events[0].state.milestone_id = Some(format!("correction-{n}"));
                let repo = &repo;
                let barrier = &barrier;
                let home = home.path();
                scope.spawn(move || {
                    let _thread_home = ScopedGwtHome::set(home);
                    barrier.wait();
                    post_submission(repo, &input)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(load_reports(&repo).unwrap().len(), 2);
}

#[test]
fn question_format_contrasts_prose_only_decisions_with_original_description_requests() {
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let repo = home.path().join("repo");
    let mut input = submission("prose-only-decision", 0);
    input.events[0].kind = PmReportKind::Decision;
    input.events[0].state.action = Some(ReportAction {
        id: "deployment-target".into(),
        kind: ReportActionKind::Decide,
        deadline: None,
    });
    input.events[0].summary.result = "Should we deploy to preview or production?".into();
    input.events[0].details = "Tell me which environment to use.".into();
    let error = post_submission(&repo, &input).unwrap_err();
    assert!(error.to_string().contains("decision packet"), "{error}");
    assert!(
        !reports_path(&repo).exists(),
        "refused questions must not persist"
    );

    // The PM classifies these requests; this is not a natural-language classifier.
    input.request_id = "original-description".into();
    input.events[0].kind = PmReportKind::Blocker;
    input.events[0].state.action = Some(ReportAction {
        id: "expected-behavior".into(),
        kind: ReportActionKind::Respond,
        deadline: None,
    });
    input.events[0].summary.result = "What behavior did you expect?".into();
    input.events[0].details =
        "Describe the expected result. Example: opening the project should restore my tabs.".into();
    let receipt = post_submission(&repo, &input).unwrap();
    assert_eq!(receipt.reports.len(), 1);
    let saved = receipt.reports[0].structured.as_ref().unwrap();
    assert_eq!(saved.summary, input.events[0].summary);
    assert_eq!(saved.details, input.events[0].details);
    assert_eq!(post_submission(&repo, &input).unwrap(), receipt);
    assert_eq!(load_reports(&repo).unwrap(), receipt.reports);
}

#[test]
fn structured_decisions_and_corrections_are_material_but_internal_actions_still_digest() {
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let repo = home.path().join("repo");
    let mut input = submission("decision", 0);
    input.events[0].kind = PmReportKind::Decision;
    input.events[0].state.action = Some(ReportAction {
        id: "choose".into(),
        kind: ReportActionKind::Decide,
        deadline: None,
    });
    input.events[0].summary.decision = Some(ReportDecision {
        question: "Ship?".into(),
        recommendation: "Wait".into(),
        reason: "CI is red".into(),
        options: vec![
            "Wait — preserve the current state".into(),
            "Investigate — collect more evidence".into(),
            "Retry — repeat the failed check".into(),
            "Cancel — stop this attempt".into(),
        ],
    });
    for count in [1, 5] {
        let mut invalid = input.clone();
        invalid.events[0].summary.decision.as_mut().unwrap().options = vec!["Choice".into(); count];
        assert!(post_submission(&repo, &invalid).is_err());
        assert!(!reports_path(&repo).exists());
    }
    let first = post_submission(&repo, &input).unwrap();
    assert_eq!(first.decisions[0].reason, PostingReason::Immediate);
    assert_eq!(load_reports(&repo).unwrap(), first.reports);
    assert_eq!(post_submission(&repo, &input).unwrap(), first);
    for count in [2, 3] {
        let mut compatible = input.clone();
        compatible.events[0]
            .summary
            .decision
            .as_mut()
            .unwrap()
            .options
            .truncate(count);
        compatible.validate().unwrap();
    }
    input.request_id = "same-decision".into();
    input.events[0].expected_revision = 1;
    assert!(post_submission(&repo, &input).unwrap().reports.is_empty());
    input.request_id = "changed-decision".into();
    input.events[0].summary.decision.as_mut().unwrap().question = "Investigate now?".into();
    assert_eq!(post_submission(&repo, &input).unwrap().reports.len(), 1);
    input.request_id = "correction".into();
    input.events[0].expected_revision = 2;
    input.events[0].state.milestone_id = Some("correction-to-decision".into());
    assert_eq!(post_submission(&repo, &input).unwrap().reports.len(), 1);
    let mut bad = submission("bad", 0);
    bad.events[0].summary.result.push('\n');
    assert!(post_submission(&repo, &bad).is_err());
    bad.events[0].summary.result = "Result\u{2028}Hidden line\u{2029}Extra line".into();
    assert!(
        post_submission(&repo, &bad).is_err(),
        "Unicode separators cannot bypass summary line bounds"
    );
    let mut batch = submission("routine-actions", 0);
    batch.events[0].event_id = "routine-1".into();
    batch.events[0].state.action = Some(ReportAction {
        id: "retry".into(),
        kind: ReportActionKind::Retry,
        deadline: None,
    });
    let mut other = batch.events[0].clone();
    other.event_id = "routine-2".into();
    batch.events.push(other);
    batch.digest = Some(ReportSummary {
        result: "Workers retrying".into(),
        ..Default::default()
    });
    assert_eq!(post_submission(&repo, &batch).unwrap().reports.len(), 1);

    batch.events.truncate(1);
    batch.digest = None;
    let event = &mut batch.events[0];
    event.expected_revision = 1;
    event.state.action = Some(ReportAction {
        id: "approve-first".into(),
        kind: ReportActionKind::Respond,
        deadline: None,
    });
    event.summary.next_action = Some("Approve the first wait".into());
    batch.request_id = "first-wait-action".into();
    assert_eq!(post_submission(&repo, &batch).unwrap().reports.len(), 1);
    batch.request_id = "same-wait-action-wording".into();
    batch.events[0].expected_revision = 2;
    batch.events[0].summary.next_action = Some("Respond to the same first wait".into());
    assert!(post_submission(&repo, &batch).unwrap().reports.is_empty());
    batch.request_id = "changed-wait-action".into();
    batch.events[0].state.action.as_mut().unwrap().id = "approve-second".into();
    batch.events[0].summary.next_action = Some("Approve the second wait".into());
    assert_eq!(post_submission(&repo, &batch).unwrap().reports.len(), 1);

    batch.request_id = "freshness-unknown".into();
    let event = &mut batch.events[0];
    event.event_id = "freshness".into();
    event.expected_revision = 0;
    event.state.action = None;
    event.state.severity = ReportSeverity::StaleUnknown;
    event.state.milestone_id = Some("freshness:unknown".into());
    event.summary.result = "Worktree freshness is unknown".into();
    event.summary.next_action = None;
    assert_eq!(
        post_submission(&repo, &batch).unwrap().decisions[0].reason,
        PostingReason::Immediate
    );
    batch.request_id = "freshness-stale".into();
    batch.events[0].expected_revision = 1;
    batch.events[0].state.milestone_id = Some("freshness:stale".into());
    batch.events[0].summary.result = "Worktree freshness is stale".into();
    assert_eq!(
        post_submission(&repo, &batch).unwrap().decisions[0].reason,
        PostingReason::Immediate
    );
    batch.request_id = "same-freshness-next-tick".into();
    batch.events[0].expected_revision = 2;
    batch.events[0].summary.result = "Only the freshness wording changed".into();
    batch.events[0].observed_at = Some(UtcTimestamp::now());
    assert!(post_submission(&repo, &batch).unwrap().reports.is_empty());
}

#[test]
fn journal_transaction_rolls_back_partial_sync_and_readback_failures() {
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let repo = home.path().join("repo");
    post_submission(&repo, &submission("first", 0)).unwrap();
    let path = reports_path(&repo);
    let before = fs::read(&path).unwrap();
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    file.lock_exclusive().unwrap();
    let record = json!({"journal_schema":2,"payload":"not committed"});
    for phase in ["partial", "sync", "readback"] {
        let result = append_record_with_sync(
            &mut file,
            &path,
            &record,
            |file, bytes| match phase {
                "partial" => {
                    file.write_all(&bytes[..7])?;
                    Err(io::Error::other("partial write"))
                }
                "readback" => file.write_all(b"{}\n"),
                _ => file.write_all(bytes),
            },
            |file, path| {
                file.sync_all()?;
                if phase == "sync" {
                    return Err(io::Error::other("injected parent fsync failure"));
                }
                sync_report_parent(path)
            },
        );
        assert!(result.is_err(), "{phase}");
        file.seek(SeekFrom::Start(0)).unwrap();
        let mut restored = Vec::new();
        file.read_to_end(&mut restored).unwrap();
        assert_eq!(restored, before, "{phase} restores original bytes");
    }
    drop(file);
    assert_eq!(load_report_journal(&repo).unwrap().receipts.len(), 1);
}

/// Issue #8602 (ruling 54, option a): a v2 line whose payload no longer
/// matches its digest is skipped, a later line that cannot replay because it
/// builds on that line is skipped too, both stay visible with their line
/// numbers, and the rest of the journal (and new appends) keep working.
#[test]
fn digest_mismatch_lines_and_their_dependents_are_skipped_visibly() {
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let repo = home.path().join("repo");
    post_submission(&repo, &submission("a", 0)).unwrap();
    let mut fatal = submission("b", 1);
    fatal.events[0].state.severity = ReportSeverity::Fatal;
    post_submission(&repo, &fatal).unwrap();
    let mut other = submission("c", 0);
    other.events[0].episode_id = "incident-2".into();
    let kept = post_submission(&repo, &other).unwrap();

    let path = reports_path(&repo);
    let text = fs::read_to_string(&path).unwrap();
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    assert!(lines[0].contains("Original failure remains unresolved."));
    lines[0] = lines[0].replace(
        "Original failure remains unresolved.",
        "Edited after the write.",
    );
    fs::write(&path, lines.join("\n") + "\n").unwrap();

    let journal = load_report_journal(&repo).unwrap();
    assert_eq!(
        journal.unreadable,
        vec![
            UnreadableLine {
                line: 1,
                reason: UnreadableReason::DigestMismatch,
                depends_on: None
            },
            UnreadableLine {
                line: 2,
                reason: UnreadableReason::DependsOnUnreadable,
                depends_on: Some(1)
            },
        ]
    );
    assert_eq!(
        journal.receipts,
        vec![kept.clone()],
        "the independent line is replayed"
    );
    assert!(crate::decision_queue::sync_pm_report_decisions(&repo).is_ok());

    // Writing resumes on top of the readable state; the skipped lines stay.
    let resumed = post_submission(&repo, &submission("d", 0)).unwrap();
    assert_eq!(resumed.decisions[0].revision, 1);
    let journal = load_report_journal(&repo).unwrap();
    assert_eq!(journal.unreadable.len(), 2);
    assert_eq!(journal.receipts, vec![kept, resumed]);
    assert!(fs::read_to_string(&path)
        .unwrap()
        .starts_with(&(lines.join("\n") + "\n")));
}

/// A replay failure that does not build on a skipped line still fails the
/// whole read, as before.
#[test]
fn an_independent_replay_failure_still_fails_the_journal() {
    let home = tempfile::tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let repo = home.path().join("repo");
    post_submission(&repo, &submission("a", 0)).unwrap();
    let path = reports_path(&repo);
    let line = fs::read_to_string(&path).unwrap();
    // The same request twice is a replay failure with no skipped line before it.
    fs::write(&path, format!("{line}{line}")).unwrap();
    assert!(load_report_journal(&repo).is_err());
}
