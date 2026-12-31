use super::{AppEventQueue, ProjectContext, UserEvent};
use gwt::{FrontendEvent, KnowledgeKind};

#[test]
fn perf_pending_count_counts_actual_queued_events_and_never_waits_for_a_writer() {
    let mut queue = AppEventQueue::default();
    queue.push_back(UserEvent::RuntimeDaemonEnsureTick).unwrap();
    queue
        .push_back(frontend(FrontendEvent::FrontendReady))
        .unwrap();
    queue
        .push_back(grid("client", "window", 80, std::time::Instant::now()))
        .unwrap();
    assert_eq!(queue.len(), 3);
    queue.pop_front();
    assert_eq!(queue.len(), 2);
    assert_eq!(queue.close().len(), 2);
    assert_eq!(queue.len(), 0);

    let (proxy, events) = super::AppEventProxy::stub();
    proxy
        .send_event(UserEvent::RuntimeDaemonEnsureTick)
        .unwrap();
    assert_eq!(proxy.pending_count(), Some(1));
    let held = events.lock().unwrap();
    assert_eq!(proxy.pending_count(), None);
    drop(held);
    assert_eq!(proxy.pending_count(), Some(1));
}

#[test]
fn explicit_update_handoff_overtakes_eight_panes_output_backlog() {
    let mut queue = AppEventQueue::default();
    for pane in 0..8 {
        queue
            .push_back(UserEvent::RuntimeOutput {
                id: format!("pane-{pane}"),
                incarnation: 1,
                data: b"redraw".to_vec(),
                seq: 1,
                screen: None,
            })
            .unwrap();
    }
    queue
        .push_back(UserEvent::ApplyUpdateRestartNow {
            state: gwt_core::update::UpdateState::UpToDate { checked_at: None },
            client_id: "update-control".into(),
        })
        .unwrap();
    assert!(
        matches!(
            queue.pop_front(),
            Some(UserEvent::ApplyUpdateRestartNow { .. })
        ),
        "an explicit apply must reach the shutdown coordinator before queued terminal output"
    );
}

fn frontend(event: FrontendEvent) -> UserEvent {
    UserEvent::Frontend {
        client_id: "client".to_string(),
        client_scope: None,
        event,
        received_at: std::time::Instant::now(),
    }
}

fn grid(client_id: &str, id: &str, cols: u16, received_at: std::time::Instant) -> UserEvent {
    UserEvent::Frontend {
        client_id: client_id.into(),
        client_scope: Some(super::ClientScope::Project(
            gwt_core::repo_hash::ProjectKey::parse("0123456789abcdef").unwrap(),
        )),
        event: FrontendEvent::UpdateTerminalGrid {
            id: id.into(),
            cols,
            rows: 24,
        },
        received_at,
    }
}

fn scoped(event: UserEvent, generation: u64) -> UserEvent {
    UserEvent::ProjectCompletion {
        context: ProjectContext {
            tab_id: "project-tab".into(),
            project_key: gwt_core::repo_hash::ProjectKey::parse("0123456789abcdef").unwrap(),
            generation,
            project_root: "/project".into(),
        },
        event: Box::new(event),
    }
}

#[test]
fn terminal_grid_queue_coalesces_at_latest_arrival_position() {
    let received_at = std::time::Instant::now();
    let mut queue = AppEventQueue::default();
    queue
        .push_back(grid("client", "window", 80, received_at))
        .unwrap();
    queue
        .push_back(frontend(FrontendEvent::UpdateTerminalGrid {
            id: "window".into(),
            cols: 100,
            rows: 24,
        }))
        .unwrap();
    queue
        .push_back(frontend(FrontendEvent::TerminalInput {
            id: "window".into(),
            data: "input".into(),
        }))
        .unwrap();
    // Equal timestamps still keep the later arrival, after the preceding layout event.
    queue
        .push_back(grid("client", "window", 120, received_at))
        .unwrap();
    assert!(matches!(queue.pop_front(), Some(UserEvent::Frontend {
        event: FrontendEvent::TerminalInput { data, .. }, ..
    }) if data == "input"));
    assert!(matches!(
        queue.pop_front(),
        Some(UserEvent::Frontend {
            event: FrontendEvent::UpdateTerminalGrid { cols: 100, .. },
            ..
        })
    ));
    assert!(matches!(queue.pop_front(), Some(UserEvent::Frontend {
        event: FrontendEvent::UpdateTerminalGrid { cols: 120, .. },
        received_at: delivered_at, ..
    }) if delivered_at == received_at));
    assert!(queue.is_empty());
}

#[test]
fn terminal_grid_queue_coalesces_clients_and_keeps_window_and_project_scope_separate() {
    let received_at = std::time::Instant::now();
    let mut queue = AppEventQueue::default();
    let mut other_project = grid("other-client", "window", 82, received_at);
    if let UserEvent::Frontend { client_scope, .. } = &mut other_project {
        *client_scope = Some(super::ClientScope::Project(
            gwt_core::repo_hash::ProjectKey::parse("fedcba9876543210").unwrap(),
        ));
    }
    queue
        .push_back(scoped(
            scoped(grid("client", "window", 80, received_at), 9),
            7,
        ))
        .unwrap();
    let distinct = [
        grid("client", "window", 81, received_at),
        scoped(scoped(other_project, 9), 7),
        scoped(
            scoped(grid("client", "other-window", 83, received_at), 9),
            7,
        ),
        scoped(scoped(grid("client", "window", 84, received_at), 9), 8),
        scoped(scoped(grid("client", "window", 85, received_at), 10), 7),
    ];
    for event in &distinct {
        queue.push_back(event.clone()).unwrap();
    }
    let latest = scoped(
        scoped(grid("other-client", "window", 120, received_at), 9),
        7,
    );
    queue.push_back(latest.clone()).unwrap();
    for expected in distinct.into_iter().chain([latest]) {
        let delivered = queue.pop_front().expect("independent grid update");
        assert_eq!(format!("{delivered:?}"), format!("{expected:?}"));
    }
    assert!(queue.is_empty());
}

#[test]
fn terminal_grid_queue_replay_cannot_replace_newer_pending_update() {
    let received_at = std::time::Instant::now();
    let old = received_at - std::time::Duration::from_secs(1);
    let layout = frontend(FrontendEvent::UpdateTerminalGrid {
        id: "layout-marker".into(),
        cols: 90,
        rows: 24,
    });
    let mut queue = AppEventQueue::default();
    queue
        .push_back(grid("client", "window", 120, received_at))
        .unwrap();
    queue.prepend(vec![
        grid("client", "window", 80, old),
        layout.clone(),
        grid("client", "window", 100, received_at),
    ]);
    // A late delivery also cannot replace a newer receive timestamp.
    queue.push_back(grid("client", "window", 90, old)).unwrap();
    assert!(matches!(
        queue.pop_front(),
        Some(UserEvent::Frontend {
            event: FrontendEvent::UpdateTerminalGrid { cols: 90, .. },
            ..
        })
    ));
    assert!(matches!(queue.pop_front(), Some(UserEvent::Frontend {
        event: FrontendEvent::UpdateTerminalGrid { cols: 120, .. },
        received_at: delivered_at, ..
    }) if delivered_at == received_at));
    assert!(queue.is_empty());

    queue.prepend(vec![
        grid("client", "window", 80, old),
        layout,
        grid("client", "window", 100, received_at),
    ]);
    assert!(matches!(
        queue.pop_front(),
        Some(UserEvent::Frontend {
            event: FrontendEvent::UpdateTerminalGrid { cols: 90, .. },
            ..
        })
    ));
    assert!(matches!(
        queue.pop_front(),
        Some(UserEvent::Frontend {
            event: FrontendEvent::UpdateTerminalGrid { cols: 100, .. },
            ..
        })
    ));
    assert!(queue.is_empty());
}

#[test]
fn terminal_grid_queue_input_and_layout_overtake_background_without_starvation() {
    let mut queue = AppEventQueue::default();
    queue
        .push_back(UserEvent::LaunchProgress {
            window_id: "launch".into(),
            message: "background".into(),
        })
        .unwrap();
    queue
        .push_back(grid("client", "window", 80, std::time::Instant::now()))
        .unwrap();
    for index in 0..10 {
        queue
            .push_back(frontend(FrontendEvent::TerminalInput {
                id: "window".into(),
                data: index.to_string(),
            }))
            .unwrap();
    }
    for index in 0..8 {
        assert!(matches!(queue.pop_front(), Some(UserEvent::Frontend {
            event: FrontendEvent::TerminalInput { data, .. }, ..
        }) if data == index.to_string()));
    }
    assert!(matches!(
        queue.pop_front(),
        Some(UserEvent::LaunchProgress { .. })
    ));
    assert!(
        matches!(
            queue.pop_front(),
            Some(UserEvent::Frontend {
                event: FrontendEvent::UpdateTerminalGrid { .. },
                ..
            })
        ),
        "background service must not reset the control burst and starve layout"
    );
    for index in 8..10 {
        assert!(matches!(queue.pop_front(), Some(UserEvent::Frontend {
            event: FrontendEvent::TerminalInput { data, .. }, ..
        }) if data == index.to_string()));
    }
    assert!(queue.is_empty());
}

#[test]
fn terminal_grid_queue_layout_precedes_background_with_bounded_burst() {
    let mut queue = AppEventQueue::default();
    queue
        .push_back(UserEvent::LaunchProgress {
            window_id: "launch".into(),
            message: "background".into(),
        })
        .unwrap();
    queue
        .push_back(frontend(FrontendEvent::UpdateTerminalGrid {
            id: "layout-marker".into(),
            cols: 90,
            rows: 24,
        }))
        .unwrap();
    queue
        .push_back(frontend(FrontendEvent::UpdateTerminalGrid {
            id: "window".into(),
            cols: 80,
            rows: 24,
        }))
        .unwrap();
    for index in 0..7 {
        queue
            .push_back(grid(
                "client",
                &index.to_string(),
                80,
                std::time::Instant::now(),
            ))
            .unwrap();
    }
    assert!(matches!(
        queue.pop_front(),
        Some(UserEvent::Frontend {
            event: FrontendEvent::UpdateTerminalGrid { cols: 90, .. },
            ..
        })
    ));
    assert!(matches!(
        queue.pop_front(),
        Some(UserEvent::Frontend {
            event: FrontendEvent::UpdateTerminalGrid { .. },
            ..
        })
    ));
    for index in 0..6 {
        assert!(matches!(queue.pop_front(), Some(UserEvent::Frontend {
            event: FrontendEvent::UpdateTerminalGrid { id, .. }, ..
        }) if id == index.to_string()));
    }
    assert!(matches!(
        queue.pop_front(),
        Some(UserEvent::LaunchProgress { .. })
    ));
    assert!(matches!(queue.pop_front(), Some(UserEvent::Frontend {
        event: FrontendEvent::UpdateTerminalGrid { id, .. }, ..
    }) if id == "6"));
    assert!(queue.is_empty());
}

#[test]
fn launch_priority_queue_controls_overtake_background_and_keep_fifo() {
    let mut queue = AppEventQueue::default();
    queue
        .push_back(frontend(FrontendEvent::LoadKnowledgeBridge {
            id: "knowledge".to_string(),
            knowledge_kind: KnowledgeKind::Issue,
            request_id: None,
            selected_number: None,
            refresh: false,
        }))
        .unwrap();
    queue
        .push_back(UserEvent::LaunchProgress {
            window_id: "launch".to_string(),
            message: "background".to_string(),
        })
        .unwrap();
    let controls = [
        FrontendEvent::LoadPmConversation {
            id: "pm".to_string(),
        },
        FrontendEvent::FocusWindow {
            id: "focus".to_string(),
        },
        FrontendEvent::ActivateWindowTab {
            id: "activate".to_string(),
        },
    ];
    for event in &controls {
        queue.push_back(frontend(event.clone())).unwrap();
    }
    for expected in controls {
        let Some(UserEvent::Frontend { event, .. }) = queue.pop_front() else {
            panic!("queued control must overtake launch background");
        };
        assert_eq!(format!("{event:?}"), format!("{expected:?}"));
    }
    assert!(matches!(
        queue.pop_front(),
        Some(UserEvent::Frontend {
            event: FrontendEvent::LoadKnowledgeBridge { .. },
            ..
        })
    ));
    assert!(matches!(
        queue.pop_front(),
        Some(UserEvent::LaunchProgress { .. })
    ));
    assert!(queue.is_empty());
}

#[test]
fn launch_priority_queue_serves_background_after_eight_controls() {
    let mut queue = AppEventQueue::default();
    queue
        .push_back(UserEvent::LaunchProgress {
            window_id: "launch".to_string(),
            message: "background".to_string(),
        })
        .unwrap();
    for index in 0..12 {
        queue
            .push_back(frontend(FrontendEvent::ActivateWindowTab {
                id: index.to_string(),
            }))
            .unwrap();
    }
    for expected in 0..8 {
        assert!(matches!(queue.pop_front(), Some(UserEvent::Frontend {
            event: FrontendEvent::ActivateWindowTab { id }, ..
        }) if id == expected.to_string()));
    }
    assert!(matches!(
        queue.pop_front(),
        Some(UserEvent::LaunchProgress { .. })
    ));
    assert!(matches!(queue.pop_front(), Some(UserEvent::Frontend {
        event: FrontendEvent::ActivateWindowTab { id }, ..
    }) if id == "8"));
}

#[test]
fn launch_priority_queue_preserves_project_context_when_prioritizing() {
    let context = ProjectContext {
        tab_id: "project-tab".to_string(),
        project_key: gwt_core::repo_hash::ProjectKey::parse("0123456789abcdef").unwrap(),
        generation: 7,
        project_root: std::path::PathBuf::from("/project"),
    };
    let mut queue = AppEventQueue::default();
    queue
        .push_back(UserEvent::LaunchProgress {
            window_id: "launch".to_string(),
            message: "background".to_string(),
        })
        .unwrap();
    queue
        .push_back(UserEvent::ProjectCompletion {
            context: context.clone(),
            event: Box::new(frontend(FrontendEvent::LoadPmConversation {
                id: "pm".to_string(),
            })),
        })
        .unwrap();
    let Some(UserEvent::ProjectCompletion {
        context: delivered_context,
        event,
    }) = queue.pop_front()
    else {
        panic!("project-scoped control must overtake launch background");
    };
    assert_eq!(delivered_context, context);
    assert!(matches!(
        *event,
        UserEvent::Frontend {
            event: FrontendEvent::LoadPmConversation { .. },
            ..
        }
    ));
}

#[test]
fn launch_priority_queue_pane_observation_overtakes_layout_backlog() {
    let project = tempfile::tempdir().unwrap();
    let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(project.path());
    let grant = gwt::agent_capability::AgentCapabilityGrant::new(
        "test-capability".to_string(),
        gwt::agent_capability::AgentSessionPrincipal::for_test(project.path(), "session").unwrap(),
    );
    let mut queue = AppEventQueue::default();
    queue
        .push_back(frontend(FrontendEvent::UpdateTerminalGrid {
            id: "layout-marker".into(),
            cols: 90,
            rows: 24,
        }))
        .unwrap();
    queue
        .push_back(frontend(FrontendEvent::UpdateTerminalGrid {
            id: "window".to_string(),
            cols: 80,
            rows: 24,
        }))
        .unwrap();
    queue
        .push_back(UserEvent::AgentFrontend {
            client_id: "agent".to_string(),
            grant,
            request: gwt::agent_capability::AgentFrontendRequest::ListWindows,
        })
        .unwrap();
    assert!(matches!(
        queue.pop_front(),
        Some(UserEvent::AgentFrontend {
            request: gwt::agent_capability::AgentFrontendRequest::ListWindows,
            ..
        })
    ));
    assert!(matches!(
        queue.pop_front(),
        Some(UserEvent::Frontend {
            event: FrontendEvent::UpdateTerminalGrid { cols: 90, .. },
            ..
        })
    ));
    assert!(matches!(
        queue.pop_front(),
        Some(UserEvent::Frontend {
            event: FrontendEvent::UpdateTerminalGrid { .. },
            ..
        })
    ));
}

#[test]
fn launch_priority_queue_close_rejects_and_moves_payloads_outside_lock() {
    let payload: std::sync::Arc<str> = "owned worker payload".into();
    let queue = std::sync::Mutex::new(AppEventQueue::default());
    let mut pending = queue.lock().unwrap();
    pending.wake_pending = true;
    pending
        .push_back(UserEvent::PreparedActiveWorkDispatch {
            context: ProjectContext {
                tab_id: "project-tab".into(),
                project_key: gwt_core::repo_hash::ProjectKey::parse("0123456789abcdef").unwrap(),
                generation: 7,
                project_root: "/project".into(),
            },
            tab_id: "project-tab".into(),
            target: super::DispatchTarget::Project(
                gwt_core::repo_hash::ProjectKey::parse("0123456789abcdef").unwrap(),
            ),
            payload: payload.clone(),
        })
        .unwrap();
    let discarded = pending.close();
    assert!(pending.closed);
    assert!(!pending.wake_pending);
    assert!(pending.is_empty());
    assert_eq!(
        std::sync::Arc::strong_count(&payload),
        2,
        "closing only transfers ownership while locked"
    );
    let error = pending
        .push_back(UserEvent::LaunchProgress {
            window_id: "rejected".into(),
            message: "exact input".into(),
        })
        .unwrap_err();
    assert!(
        matches!(error.0, UserEvent::LaunchProgress { window_id, message } if window_id == "rejected" && message == "exact input")
    );
    drop(pending);
    assert!(queue.try_lock().is_ok());
    drop(discarded);
    assert_eq!(
        std::sync::Arc::strong_count(&payload),
        1,
        "pending payload is released outside the lock"
    );
}

#[test]
fn owner_output_backpressure_bounds_a_stream_and_preserves_other_project_and_status_fifo() {
    use gwt::project_runtime::events::OwnerEvent;
    let context = ProjectContext {
        tab_id: "a".into(),
        project_key: gwt_core::repo_hash::ProjectKey::parse("0123456789abcdef").unwrap(),
        generation: 1,
        project_root: "/project-a".into(),
    };
    let mut other = context.clone();
    other.tab_id = "b".into();
    other.project_key = gwt_core::repo_hash::ProjectKey::parse("fedcba9876543210").unwrap();
    other.project_root = "/project-b".into();
    let identity = gwt::daemon_subscriber::ProjectOwnerIdentity {
        pid: 42,
        host_started_at: 100,
        host_instance_id: "owner".into(),
    };
    let output = |context: &ProjectContext, id: &str, seq| UserEvent::ProjectOwnerEvent {
        context: context.clone(),
        connection_id: 1,
        identity: identity.clone(),
        event: OwnerEvent::Output {
            id: id.into(),
            incarnation: 7,
            data: vec![b'x'; 1024],
            seq,
            previous_seq: Some(seq - 1),
            screen: "latest screen".into(),
            screen_ansi: b"latest ANSI".to_vec(),
            screen_seq: seq,
        },
    };
    let mut queue = AppEventQueue::default();
    queue.push_back(output(&context, "pane-a", 1)).unwrap();
    queue.push_back(output(&other, "pane-b", 1)).unwrap();
    for seq in 2..=100 {
        queue.push_back(output(&context, "pane-a", seq)).unwrap();
    }
    assert_eq!(
        queue.len(),
        2,
        "one pending owner stream slot per pane; A cannot retain a byte backlog ahead of B"
    );
    queue
        .push_back(UserEvent::ProjectOwnerEvent {
            context: context.clone(),
            connection_id: 1,
            identity: identity.clone(),
            event: OwnerEvent::Status {
                id: "pane-a".into(),
                incarnation: 7,
                status: gwt::WindowProcessStatus::Stopped,
                raw_status: gwt::WindowProcessStatus::Stopped,
                detail: None,
                exit_confirmed: true,
                exit_code: Some(0),
                hook_status: None,
                stopped_by: None,
            },
        })
        .unwrap();
    queue.push_back(output(&context, "pane-a", 101)).unwrap();
    queue
        .push_back(frontend(FrontendEvent::FrontendReady))
        .unwrap();
    assert!(
        matches!(queue.pop_front(), Some(UserEvent::Frontend { .. })),
        "control remains responsive"
    );
    assert!(
        matches!(queue.pop_front(), Some(UserEvent::ProjectOwnerEvent { context: b, event: OwnerEvent::Output { id, .. }, .. }) if b == other && id == "pane-b"),
        "B progresses before the latest A repair"
    );
    assert!(
        matches!(
            queue.pop_front(),
            Some(UserEvent::ProjectOwnerEvent {
                event: OwnerEvent::Status { .. },
                ..
            })
        ),
        "status/control events are never conflated"
    );
    assert!(
        matches!(
            queue.pop_front(),
            Some(UserEvent::ProjectOwnerEvent {
                event: OwnerEvent::Output {
                    seq: 101,
                    previous_seq: Some(100),
                    data,
                    ..
                },
                ..
            }) if data == vec![b'x'; 1024]
        ),
        "the latest A output still repairs the gap across the status change"
    );
    assert!(queue.pop_front().is_none());
}

#[test]
fn owner_output_queue_preserves_contiguous_bytes_up_to_one_pty_batch() {
    use gwt::pane_runtime::OUTPUT_BATCH_MAX_BYTES;
    use gwt::project_runtime::events::OwnerEvent;

    let output = |seq, previous_seq, data| {
        scoped(
            UserEvent::ProjectOwnerEvent {
                context: ProjectContext {
                    tab_id: "project-tab".into(),
                    project_key: gwt_core::repo_hash::ProjectKey::parse("0123456789abcdef")
                        .unwrap(),
                    generation: 1,
                    project_root: "/project".into(),
                },
                connection_id: 1,
                identity: gwt::daemon_subscriber::ProjectOwnerIdentity {
                    pid: 42,
                    host_started_at: 100,
                    host_instance_id: "owner".into(),
                },
                event: OwnerEvent::Output {
                    id: "pane-a".into(),
                    incarnation: 7,
                    data,
                    seq,
                    previous_seq,
                    screen: format!("screen {seq}"),
                    screen_ansi: format!("ansi {seq}").into_bytes(),
                    screen_seq: seq,
                },
            },
            1,
        )
    };
    let mut queue = AppEventQueue::default();
    let mut expected = vec![b'x'; OUTPUT_BATCH_MAX_BYTES - 2];
    queue
        .push_back(output(5, Some(2), expected.clone()))
        .unwrap();
    queue.push_back(output(9, Some(5), vec![b'y'])).unwrap();
    queue.push_back(output(10, Some(9), vec![b'z'])).unwrap();
    let Some(UserEvent::ProjectCompletion { event, .. }) = queue.pop_front() else {
        panic!("expected the coalesced frame");
    };
    let UserEvent::ProjectOwnerEvent {
        event:
            OwnerEvent::Output {
                data,
                seq,
                previous_seq,
                screen,
                screen_ansi,
                screen_seq,
                ..
            },
        ..
    } = *event
    else {
        panic!("expected the owner output");
    };
    expected.extend_from_slice(b"yz");
    assert_eq!(data, expected);
    assert_eq!((seq, previous_seq, screen_seq), (10, Some(2), 10));
    assert_eq!(screen, "screen 10");
    assert_eq!(screen_ansi, b"ansi 10");
    assert!(queue.pop_front().is_none());

    for (first_len, predecessor) in [(OUTPUT_BATCH_MAX_BYTES, 5), (1, 6)] {
        queue
            .push_back(output(5, Some(2), vec![b'x'; first_len]))
            .unwrap();
        queue
            .push_back(output(9, Some(predecessor), vec![b'y']))
            .unwrap();
        let Some(UserEvent::ProjectCompletion { event, .. }) = queue.pop_front() else {
            panic!("expected one repair frame");
        };
        assert!(matches!(
            *event,
            UserEvent::ProjectOwnerEvent {
                event: OwnerEvent::Output { data, seq: 9, previous_seq, .. },
                ..
            } if data == b"y" && previous_seq == Some(predecessor)
        ));
        assert!(queue.pop_front().is_none());
    }
}

// Issue #5016 T-RNDR: five agents stream at once, so a pane's pending output is
// rarely the queue tail. Discarding it across another pane's output forged a
// gap that the GUI repaired with a full-scrollback snapshot per pane, about
// every two seconds. Other panes' outputs do not order this pane's bytes, so
// the slot merges losslessly and moves to the tail behind them.
#[test]
fn owner_output_merges_across_other_pane_output_without_forging_a_gap() {
    use gwt::project_runtime::events::OwnerEvent;
    let context = ProjectContext {
        tab_id: "a".into(),
        project_key: gwt_core::repo_hash::ProjectKey::parse("0123456789abcdef").unwrap(),
        generation: 1,
        project_root: "/project-a".into(),
    };
    let identity = gwt::daemon_subscriber::ProjectOwnerIdentity {
        pid: 42,
        host_started_at: 100,
        host_instance_id: "owner".into(),
    };
    let output = |id: &str, seq, previous_seq, data: &[u8]| UserEvent::ProjectOwnerEvent {
        context: context.clone(),
        connection_id: 1,
        identity: identity.clone(),
        event: OwnerEvent::Output {
            id: id.into(),
            incarnation: 7,
            data: data.to_vec(),
            seq,
            previous_seq: Some(previous_seq),
            screen: format!("screen {seq}"),
            screen_ansi: format!("ansi {seq}").into_bytes(),
            screen_seq: seq,
        },
    };
    let mut queue = AppEventQueue::default();
    queue.push_back(output("pane-a", 1, 0, b"a1")).unwrap();
    queue.push_back(output("pane-b", 2, 0, b"b2")).unwrap();
    queue.push_back(output("pane-a", 3, 1, b"a3")).unwrap();

    assert!(
        matches!(
            queue.pop_front(),
            Some(UserEvent::ProjectOwnerEvent { event: OwnerEvent::Output { ref id, .. }, .. })
                if id == "pane-b"
        ),
        "B is not held behind A's backlog"
    );
    let Some(UserEvent::ProjectOwnerEvent {
        event:
            OwnerEvent::Output {
                id,
                data,
                seq,
                previous_seq,
                ..
            },
        ..
    }) = queue.pop_front()
    else {
        panic!("expected pane A's merged output");
    };
    assert_eq!(id, "pane-a");
    assert_eq!(data, b"a1a3", "no pane A byte is discarded");
    assert_eq!(
        (seq, previous_seq),
        (3, Some(0)),
        "the merged output keeps A's first predecessor, so no repair runs"
    );
    assert!(queue.pop_front().is_none());
}
