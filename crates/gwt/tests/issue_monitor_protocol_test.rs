use gwt::{
    BackendEvent, FrontendEvent, IssueMonitorInboxItem, IssueMonitorIssue, IssueMonitorIssueState,
    IssueMonitorLaunchPlan, IssueMonitorStatusView, KnowledgeListItem, MonitorInboxState,
};

#[test]
fn repository_labels_requests_support_cached_and_explicit_refresh_reads() {
    for refresh in [false, true] {
        let event = serde_json::from_value::<FrontendEvent>(serde_json::json!({
            "kind": "get_repository_labels", "refresh": refresh,
        }));
        assert!(
            event.is_ok(),
            "repository label request must decode: {event:?}"
        );
    }
}

#[test]
fn repository_labels_reply_preserves_color_and_stale_error() {
    let reply = BackendEvent::RepositoryLabels {
        project_root: "/project".into(),
        labels: vec![gwt::issue_cache::RepositoryLabel {
            name: "backend".into(),
            color: "123abc".into(),
        }],
        loaded: true,
        error: Some("offline".into()),
    };
    assert_eq!(reply.delivery_policy().kind, "repository_labels");
    assert_eq!(
        format!("{:?}", reply.delivery_policy().backpressure),
        "ClientScopedSnapshot"
    );
    let value = serde_json::to_value(reply).unwrap();
    assert_eq!(value["labels"][0]["color"], "123abc");
    assert_eq!(value["loaded"], true);
    assert_eq!(value["error"], "offline");
}

#[test]
fn agent_capacity_override_wire_accepts_auto_and_rejects_non_positive() {
    let automatic = serde_json::json!({
        "kind": "set_issue_monitor_max_active_agents",
        "max_active_agents": null,
    });
    let event: FrontendEvent = serde_json::from_value(automatic.clone())
        .expect("null explicitly restores automatic capacity");
    assert!(matches!(
        event,
        FrontendEvent::SetIssueMonitorMaxActiveAgents {
            max_active_agents: None
        }
    ));
    for invalid in [serde_json::json!(0), serde_json::json!(-1)] {
        assert!(
            serde_json::from_value::<FrontendEvent>(serde_json::json!({
                "kind": "set_issue_monitor_max_active_agents", "max_active_agents": invalid,
            }))
            .is_err(),
            "a manual limit must be positive"
        );
    }
}

#[test]
fn frontend_issue_monitor_allowed_labels_use_snake_case_wire_shape() {
    for labels in [
        serde_json::json!(["Server", "backend"]),
        serde_json::json!([]),
    ] {
        let wire = serde_json::json!({
            "kind": "set_issue_monitor_allowed_labels",
            "allowed_labels": labels,
        });
        let event: FrontendEvent = serde_json::from_value(wire).expect("allowed labels event");
        assert!(
            matches!(event, FrontendEvent::SetIssueMonitorAllowedLabels { allowed_labels, request_id: None }
            if serde_json::to_value(&allowed_labels).expect("serialize labels") == labels)
        );
    }
}

#[test]
fn allowed_labels_failure_has_request_identity_and_lossless_reply_policy() {
    let event: FrontendEvent = serde_json::from_value(serde_json::json!({
        "kind": "set_issue_monitor_allowed_labels", "allowed_labels": ["Server"], "request_id": 41,
    }))
    .expect("correlated label command");
    assert!(matches!(
        event,
        FrontendEvent::SetIssueMonitorAllowedLabels {
            request_id: Some(41),
            ..
        }
    ));
    let failure = BackendEvent::IssueMonitorAllowedLabelsWriteFailed {
        request_id: 41,
        outcome_unknown: true,
    };
    let policy = failure.delivery_policy();
    assert_eq!(policy.kind, "issue_monitor_allowed_labels_write_failed");
    assert_eq!(format!("{:?}", policy.backpressure), "ClientScopedSnapshot");
    assert_eq!(
        serde_json::to_value(failure).expect("failure wire shape"),
        serde_json::json!({
            "kind": "issue_monitor_allowed_labels_write_failed", "request_id": 41, "outcome_unknown": true,
        })
    );
}

#[test]
fn frontend_issue_monitor_events_use_snake_case_wire_shape() {
    let event: FrontendEvent =
        serde_json::from_str(r#"{"kind":"set_issue_monitor_enabled","enabled":true}"#)
            .expect("set enabled event");
    assert!(matches!(
        event,
        FrontendEvent::SetIssueMonitorEnabled { enabled: true }
    ));

    // SPEC #3200 T-047: the autonomous-mode toggle wire shape must deserialize.
    let event: FrontendEvent =
        serde_json::from_str(r#"{"kind":"set_issue_monitor_autonomous_mode","enabled":true}"#)
            .expect("autonomous mode enabled event");
    assert!(matches!(
        event,
        FrontendEvent::SetIssueMonitorAutonomousMode { enabled: true }
    ));
    let event: FrontendEvent =
        serde_json::from_str(r#"{"kind":"set_issue_monitor_autonomous_mode","enabled":false}"#)
            .expect("autonomous mode disabled event");
    assert!(matches!(
        event,
        FrontendEvent::SetIssueMonitorAutonomousMode { enabled: false }
    ));

    let event: FrontendEvent =
        serde_json::from_str(r#"{"kind":"issue_monitor_launch_now","issue_number":42}"#)
            .expect("launch now event");
    assert!(matches!(
        event,
        FrontendEvent::IssueMonitorLaunchNow {
            issue_number: 42,
            linked_issue_kind: None
        }
    ));

    let event: FrontendEvent = serde_json::from_str(
        r#"{"kind":"issue_monitor_launch_now","issue_number":3165,"linked_issue_kind":"spec"}"#,
    )
    .expect("configure spec event");
    assert!(matches!(
        event,
        FrontendEvent::IssueMonitorLaunchNow {
            issue_number: 3165,
            linked_issue_kind: Some(gwt::LinkedIssueKind::Spec)
        }
    ));

    // Issue #3628 AC-3: the GUI recovery for a row whose launch is already
    // gone. It deliberately names no launch identity — an `agent_failed` row
    // has none left, which is the whole defect this Issue reports.
    let event: FrontendEvent =
        serde_json::from_str(r#"{"kind":"issue_monitor_requeue","issue_number":3628}"#)
            .expect("requeue event");
    assert!(matches!(
        event,
        FrontendEvent::IssueMonitorRequeue { issue_number: 3628 }
    ));

    let event: FrontendEvent = serde_json::from_str(
        r#"{"kind":"issue_monitor_configure_issue","issue_number":3165,"linked_issue_kind":"spec"}"#,
    )
    .expect("configure spec event");
    assert!(matches!(
        event,
        FrontendEvent::IssueMonitorConfigureIssue {
            issue_number: 3165,
            linked_issue_kind: Some(gwt::LinkedIssueKind::Spec)
        }
    ));

    let event: FrontendEvent =
        serde_json::from_str(r#"{"kind":"issue_monitor_configure_profile"}"#)
            .expect("configure profile event");
    assert!(matches!(event, FrontendEvent::IssueMonitorConfigureProfile));

    let event: FrontendEvent = serde_json::from_str(
        r#"{"kind":"reorder_issue_monitor_issues","issue_numbers":[44,42,43]}"#,
    )
    .expect("reorder event");
    assert!(matches!(
        event,
        FrontendEvent::ReorderIssueMonitorIssues { issue_numbers } if issue_numbers == vec![44, 42, 43]
    ));

    // SPEC #3165 TQ-9: the row's "Remove from queue" action must reach the
    // backend instead of being rejected as an unknown variant.
    let event: FrontendEvent =
        serde_json::from_str(r#"{"kind":"issue_monitor_queue_remove","issue_numbers":[42]}"#)
            .expect("queue remove event");
    assert!(matches!(
        event,
        FrontendEvent::IssueMonitorQueueRemove { issue_numbers } if issue_numbers == vec![42]
    ));

    let event: FrontendEvent = serde_json::from_str(
        r#"{"kind":"set_issue_monitor_max_active_agents","max_active_agents":3}"#,
    )
    .expect("max active event");
    assert!(matches!(
        event,
        FrontendEvent::SetIssueMonitorMaxActiveAgents {
            max_active_agents: Some(3)
        }
    ));

    let event: FrontendEvent = serde_json::from_str(
        r#"{"kind":"agent_issue_monitor_scan_now","expected_project_scope":"scope-123"}"#,
    )
    .expect("authenticated agent scan-now event");
    assert!(matches!(
        event,
        FrontendEvent::AgentIssueMonitorScanNow {
            expected_project_scope,
            launch_now: None,
        } if expected_project_scope == "scope-123"
    ));

    let event: FrontendEvent = serde_json::from_str(
        r#"{"kind":"quick_register_issue","title":"Investigate Intake registration","launch":true}"#,
    )
    .expect("quick issue event");
    assert!(matches!(
        event,
        FrontendEvent::QuickRegisterIssue { title, launch: true }
            if title == "Investigate Intake registration"
    ));
}

#[test]
fn agent_issue_monitor_scan_result_uses_a_truthful_wire_shape() {
    let accepted = serde_json::to_value(BackendEvent::IssueMonitorScanRequestResult {
        accepted: true,
        reason: None,
    })
    .expect("accepted result");
    assert_eq!(
        accepted,
        serde_json::json!({
            "kind": "issue_monitor_scan_request_result",
            "accepted": true,
            "reason": null,
        })
    );

    let unavailable = serde_json::to_value(BackendEvent::IssueMonitorScanRequestResult {
        accepted: false,
        reason: Some("scan_already_in_flight".to_string()),
    })
    .expect("unavailable result");
    assert_eq!(unavailable["accepted"], false);
    assert_eq!(unavailable["reason"], "scan_already_in_flight");

    let policy = BackendEvent::IssueMonitorScanRequestResult {
        accepted: true,
        reason: None,
    }
    .delivery_policy();
    assert_eq!(policy.kind, "issue_monitor_scan_request_result");
    assert_eq!(format!("{:?}", policy.backpressure), "ClientScopedSnapshot");
}

#[test]
fn backend_issue_monitor_status_serializes_for_monitor_card() {
    let event = BackendEvent::IssueMonitorStatus {
        status: Box::new(IssueMonitorStatusView {
            verification_capacity: None,
            event_history: Vec::new(),
            agent_roster_capacity: None,
            agent_roster_revision: None,
            max_active_agents_scope: "machine".to_string(),
            agent_capacity: Default::default(),
            max_active_agents_override: Some(1),
            max_active_last_change: None,
            enabled: true,
            state: "scanning".to_string(),
            queue_len: 2,
            terminal_queue_len: 0,
            terminal_queue: Vec::new(),
            terminal_queue_auto_refill: false,
            terminal_queue_auto_refill_limit: 0,
            terminal_queue_refill_hold: None,
            allowed_labels: Vec::new(),
            label_excluded_count: 0,
            label_excluded_issues: Vec::new(),
            unqueued_open_count: 0,
            other_terminal_queue_count: 0,
            active_count: 1,
            drain: None,
            needs_human_count: Some(0),
            max_active_agents: 3,
            total_candidates: 8,
            active_issue_number: Some(42),
            last_scan_at: Some("2026-06-23T10:00:00Z".to_string()),
            last_error: None,
            launch_profile_source: gwt::IssueMonitorLaunchProfileSource::LastSettings,
            launch_profile_summary: "codex / gpt-5.5 / high / host".to_string(),
            autonomous_mode: false,
            automatic_start_notice: false,
            quota_hold: None,
            github_budget: None,
            update_drain: None,
            update_drain_release: None,
            autonomous_issues: Vec::new(),
            tier_facts: Vec::new(),
            tier_config_token: String::new(),
            launch_tiers: Vec::new(),
            agent_blackout: None,
            launch_profile_candidates: Vec::new(),
            effective_launch_profile: None,
            provider_quota_holds: Vec::new(),
            usage_threshold_percent: 80,
        }),
    };

    let value = serde_json::to_value(event).expect("serialize status");

    assert_eq!(value["kind"], "issue_monitor_status");
    // SPEC #3914 FR-009: the pool projection is always present on the wire.
    assert_eq!(
        value["status"]["launch_profile_candidates"],
        serde_json::json!([])
    );
    assert!(value["status"].get("usage_threshold_percent").is_none());
    assert_eq!(value["status"]["enabled"], true);
    assert_eq!(value["status"]["queue_len"], 2);
    assert_eq!(value["status"]["active_count"], 1);
    assert_eq!(value["status"]["needs_human_count"], 0);
    assert_eq!(value["status"]["max_active_agents"], 3);
    assert_eq!(value["status"]["total_candidates"], 8);
    assert_eq!(value["status"]["active_issue_number"], 42);
    assert_eq!(value["status"]["launch_profile_source"], "last_settings");
    let mut status = value["status"].clone();
    status["tier_facts"] = serde_json::json!([{
        "issue_number": 42, "recorded_launch_tier": 0, "recorded_landing_tier": 0,
        "history_floor": 0, "minimum_tier_override": 0,
        "agent_failures": 1, "next_minimum_tier": 1,
        "confirmed_launch": {"tier": 0, "window_id": "tab-1::agent-42", "delivery_id": "launch:effect-42"}
    }]);
    let decoded: IssueMonitorStatusView = serde_json::from_value(status.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(decoded).unwrap()["tier_facts"],
        status["tier_facts"]
    );
    status.as_object_mut().unwrap().remove("tier_facts");
    status.as_object_mut().unwrap().remove("needs_human_count");
    let legacy: IssueMonitorStatusView = serde_json::from_value(status).unwrap();
    assert_eq!(legacy.needs_human_count, None);
    assert!(serde_json::to_value(legacy)
        .unwrap()
        .get("tier_facts")
        .is_none());
    assert_eq!(
        value["status"]["launch_profile_summary"],
        "codex / gpt-5.5 / high / host"
    );
}

#[test]
fn backend_issue_monitor_inbox_and_toast_are_serializable() {
    let item = IssueMonitorInboxItem {
        start_waits: Vec::new(),
        dependency: None,
        issue: IssueMonitorIssue {
            author_login: None,
            number: 42,
            title: "Improve monitor".to_string(),
            labels: vec!["auto-improve".to_string()],
            state: IssueMonitorIssueState::Open,
            body: Some("Issue body".to_string()),
            url: Some("https://github.com/example/repo/issues/42".to_string()),
            readiness: gwt::IssueMonitorReadiness::NotApplicable,
            updated_at: None,
        },
        state: MonitorInboxState::Queued,
        claim_id: Some("claim-a".to_string()),
        blocked_by_owner: None,
        claim_expires_at: None,
        blocked_by_claim_id: None,
        claim_block_issue_updated_at: None,
        launched_window_id: None,
        launch_plan: Some(IssueMonitorLaunchPlan {
            branch_name: "work/issue-42".to_string(),
            linked_issue_kind: gwt::LinkedIssueKind::Issue,
            prompt: "$gwt-execute #42".to_string(),
        }),
        error_message: None,
        exclusion_reason: None,
    };
    let inbox = serde_json::to_value(BackendEvent::IssueMonitorInbox { items: vec![item] })
        .expect("serialize inbox");
    let toast = serde_json::to_value(BackendEvent::IssueMonitorToast {
        host_notice: false,
        notification_transition: None,
        notification_transition_id: None,
        level: "info".to_string(),
        message: "Issue queued".to_string(),
        issue_number: Some(42),
    })
    .expect("serialize toast");
    // Issue #8522: the producer names one of the three categories on every toast.
    let category = |level: &str, transition| {
        serde_json::to_value(BackendEvent::IssueMonitorToast {
            host_notice: false,
            notification_transition: transition,
            notification_transition_id: None,
            level: level.to_string(),
            message: String::new(),
            issue_number: None,
        })
        .expect("serialize categorized toast")["notice_category"]
            .clone()
    };
    for level in ["info", "warn", "error", "success", "unknown", ""] {
        assert_eq!(category(level, None), "info", "level {level}");
    }
    assert_eq!(category("done", None), "report");
    for level in ["info", "warn", "error", "done"] {
        assert_eq!(
            category(
                level,
                Some(gwt::issue_monitor::MonitorNotificationTransition::NeedsHuman)
            ),
            "decision",
            "level {level}"
        );
    }
    let launch_failed = serde_json::to_value(BackendEvent::IssueMonitorLaunchFailed {
        issue_number: 42,
        message: "Launch failed".to_string(),
    })
    .expect("serialize launch failed");

    assert_eq!(inbox["kind"], "issue_monitor_inbox");
    assert_eq!(inbox["items"][0]["issue"]["number"], 42);
    assert_eq!(inbox["items"][0]["state"], "queued");
    assert_eq!(
        inbox["items"][0]["launch_plan"]["branch_name"],
        "work/issue-42"
    );
    assert_eq!(
        inbox["items"][0]["launch_plan"]["prompt"],
        "$gwt-execute #42"
    );
    assert_eq!(inbox["items"][0]["issue"]["body"], "Issue body");
    assert_eq!(
        inbox["items"][0]["issue"]["url"],
        "https://github.com/example/repo/issues/42"
    );
    assert_eq!(toast["kind"], "issue_monitor_toast");
    assert_eq!(toast["issue_number"], 42);
    assert_eq!(launch_failed["kind"], "issue_monitor_launch_failed");
    assert_eq!(launch_failed["issue_number"], 42);
    assert_eq!(launch_failed["message"], "Launch failed");
}

#[test]
fn backend_exclusion_states_and_reason_use_stable_wire_names() {
    for (state, wire_state) in [
        (MonitorInboxState::NotReady, "not_ready"),
        (MonitorInboxState::SourceExcluded, "source_excluded"),
        (
            MonitorInboxState::BlockedByDependency,
            "blocked_by_dependency",
        ),
    ] {
        let item = IssueMonitorInboxItem {
            start_waits: Vec::new(),
            dependency: None,
            issue: IssueMonitorIssue {
                author_login: None,
                number: 42,
                title: "Excluded issue".to_string(),
                labels: vec!["hold".to_string()],
                state: IssueMonitorIssueState::Open,
                body: None,
                url: None,
                readiness: gwt::IssueMonitorReadiness::NotApplicable,
                updated_at: None,
            },
            state,
            claim_id: None,
            blocked_by_owner: None,
            claim_expires_at: None,
            blocked_by_claim_id: None,
            claim_block_issue_updated_at: None,
            launched_window_id: None,
            launch_plan: None,
            error_message: None,
            exclusion_reason: Some("Untrusted source; PM triage required".to_string()),
        };

        let mut value = serde_json::to_value(item).expect("serialize excluded inbox item");
        if state == MonitorInboxState::BlockedByDependency {
            value["dependency"] = serde_json::json!({
                "blocked_by": [{ "number": 44 }],
                "cycle": true,
                "bundle_with": []
            });
            value["exclusion_reason"] = serde_json::json!(
                "Blocked by #44; Dependency cycle detected; cyclic dependencies ignored"
            );
            let decoded: IssueMonitorInboxItem =
                serde_json::from_value(value.clone()).expect("decode dependency projection");
            assert_eq!(serde_json::to_value(decoded).unwrap(), value);
            assert_eq!(value["dependency"]["blocked_by"][0]["number"], 44);
            assert_eq!(value["dependency"]["cycle"], true);
            assert_eq!(value["dependency"]["bundle_with"], serde_json::json!([]));
        }
        assert_eq!(value["state"], wire_state);
        assert_eq!(
            value["exclusion_reason"],
            if state == MonitorInboxState::BlockedByDependency {
                "Blocked by #44; Dependency cycle detected; cyclic dependencies ignored"
            } else {
                "Untrusted source; PM triage required"
            }
        );
    }
}

#[test]
fn knowledge_list_item_monitor_projection_is_backward_compatible() {
    let legacy = serde_json::json!({
        "number": 42,
        "title": "Legacy issue",
        "state": "open",
        "meta": "Updated now",
        "labels": ["bug"],
        "linked_branch_count": 0,
        "related_work_count": 0,
        "related_session_count": 0,
        "match_score": null,
        "is_spec": false
    });
    let legacy_item: KnowledgeListItem =
        serde_json::from_value(legacy).expect("legacy knowledge item must deserialize");
    assert_eq!(legacy_item.monitor_state, None);
    assert_eq!(legacy_item.queue_position, None);
    assert_eq!(legacy_item.exclusion_reason, None);
    // SPEC-3671 FR-012: the Issue -> Work correlation defaults to empty on rows
    // written before it existed.
    assert!(legacy_item.related_work_refs.is_empty());

    let projected = KnowledgeListItem {
        number: 42,
        title: "Excluded issue".to_string(),
        state: "open".to_string(),
        meta: "Updated now".to_string(),
        labels: vec!["hold".to_string()],
        linked_branch_count: 0,
        related_work_count: 0,
        related_session_count: 0,
        match_score: None,
        is_spec: false,
        parent_spec: None,
        monitor_state: Some(MonitorInboxState::SourceExcluded),
        queue_position: Some(3),
        queued_by: None,
        exclusion_reason: Some("Untrusted source; PM triage required".to_string()),
        related_work_refs: vec![gwt::KnowledgeWorkRefView {
            id: "work-42".to_string(),
            branch: Some("work/issue-42".to_string()),
            worktree_path: None,
            updated_at: "2026-08-19T00:00:00Z".to_string(),
        }],
    };
    let value = serde_json::to_value(projected).expect("serialize projected knowledge item");
    assert_eq!(value["state"], "open");
    assert_eq!(value["monitor_state"], "source_excluded");
    assert_eq!(value["queue_position"], 3);
    assert_eq!(
        value["exclusion_reason"],
        "Untrusted source; PM triage required"
    );
    assert_eq!(value["related_work_refs"][0]["id"], "work-42");
    assert_eq!(value["related_work_refs"][0]["branch"], "work/issue-42");
}

#[test]
fn kanban_queue_move_and_refill_events_decode() {
    for payload in [
        r#"{"kind":"issue_monitor_queue_move","issue_number":42,"position":0}"#,
        r#"{"kind":"set_issue_monitor_auto_refill","enabled":true,"limit":5}"#,
    ] {
        let _: FrontendEvent = serde_json::from_str(payload).expect("Kanban control decodes");
    }
}
