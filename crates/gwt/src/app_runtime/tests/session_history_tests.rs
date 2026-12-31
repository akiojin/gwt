//! SPEC #3340 FR-013, FR-035: a saved agent Session stays readable after its
//! window is gone, and a person can write to go on from it.

use super::*;

struct Fixture {
    runtime: AppRuntime,
    recorded: Arc<Mutex<Vec<UserEvent>>>,
    tasks: BlockingTestTaskQueue,
    repo: PathBuf,
}

fn fixture(temp: &Path) -> Fixture {
    let repo = temp.join("repo");
    init_git_clone_with_origin(&repo);
    let tab = sample_project_tab("tab-1", "Repo", repo.clone(), ProjectKind::Git, &[]);
    let (mut runtime, recorded) = sample_runtime_with_events(temp, vec![tab], Some("tab-1"));
    let (spawner, tasks) = BlockingTaskSpawner::queued();
    runtime.blocking_tasks = spawner;
    Fixture {
        runtime,
        recorded,
        tasks,
        repo,
    }
}

impl Fixture {
    fn stopped_session(&self, id: &str, worktree: &Path) -> gwt_agent::Session {
        let mut session =
            gwt_agent::Session::new(worktree, "develop", gwt_agent::AgentId::ClaudeCode);
        session.id = id.into();
        session.agent_session_id = Some(format!("native-{id}"));
        session.status = gwt_agent::AgentStatus::Stopped;
        session.save(&self.runtime.sessions_dir).unwrap();
        session
    }

    fn send(&mut self, event: serde_json::Value) -> Vec<serde_json::Value> {
        self.runtime
            .handle_frontend_event("client-1".into(), serde_json::from_value(event).unwrap())
            .iter()
            .map(|event| serde_json::to_value(&event.event).unwrap())
            .collect()
    }

    /// Read one Session and return its only reply.
    fn history(&mut self, request: serde_json::Value) -> serde_json::Value {
        self.reply(request, "session_history")
    }

    fn reply(&mut self, request: serde_json::Value, kind: &str) -> serde_json::Value {
        assert!(
            self.send(request).is_empty(),
            "the stores are read off the event loop"
        );
        let task = self.tasks.lock().unwrap().remove(0);
        task();
        let recorded = std::mem::take(&mut *self.recorded.lock().unwrap());
        let mut replies = recorded
            .iter()
            .filter_map(|event| match recorded_project_payload(event) {
                UserEvent::Dispatch(events) => Some(events),
                _ => None,
            })
            .flatten()
            .map(|event| serde_json::to_value(&event.event).unwrap())
            .filter(|event| event["kind"] == kind)
            .collect::<Vec<_>>();
        assert_eq!(replies.len(), 1);
        replies.remove(0)
    }

    fn write(&mut self, session: &str, text: &str) -> serde_json::Value {
        let mut results = self
            .send(serde_json::json!({
                "kind": "continue_session",
                "operation_id": "operation-1",
                "session_id": session,
                "text": text,
            }))
            .into_iter()
            .filter(|event| event["kind"] == "session_continue_result")
            .collect::<Vec<_>>();
        assert_eq!(results.len(), 1, "one answer says where the words went");
        assert!(
            self.runtime.launch_first_message.borrow().is_none(),
            "no later launch may read these words"
        );
        results.remove(0)
    }
}

#[test]
fn a_stopped_agents_conversation_and_output_are_read_without_its_window() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let native_home = temp.path().join("claude-home");
    let _claude_home = ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", &native_home);
    let mut fixture = fixture(temp.path());
    let session = fixture.stopped_session("ended", &fixture.repo.clone());
    let native = native_home.join("projects/project");
    fs::create_dir_all(&native).unwrap();
    fs::write(
        native.join("native-ended.jsonl"),
        format!(
            "{}\n",
            serde_json::json!({
                "type": "assistant", "uuid": "answer", "sessionId": "native-ended",
                "cwd": fixture.repo,
                "message": {"role": "assistant", "content": [{"type": "text", "text": "Done."}]}
            })
        ),
    )
    .unwrap();
    let output = fixture.runtime.sessions_dir.join("output");
    fs::create_dir_all(&output).unwrap();
    fs::write(output.join("ended.ansi"), b"$ cargo test").unwrap();

    let reply = fixture.history(serde_json::json!({
        "kind": "load_session_history", "request_id": 7,
        "session_id": "ended", "include_output": true,
    }));
    assert_eq!(reply["request_id"], 7);
    let history = &reply["history"];
    assert_eq!(history["record"]["status"], "stopped");
    assert_eq!(history["record"]["running"], false);
    assert_eq!(
        history["record"]["ended_at"],
        session.updated_at.to_rfc3339()
    );
    assert_eq!(
        history["record"]["continuation"],
        serde_json::json!({"available": true, "keeps_conversation": true})
    );
    assert_eq!(history["conversation"]["messages"][0]["text"], "Done.");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(history["output_base64"].as_str().unwrap())
            .unwrap(),
        b"$ cargo test"
    );

    assert!(history["record"].get("not_resumed").is_none());

    fixture.runtime.not_resumed.insert(
        "ended".into(),
        gwt::session_history::SessionNotResumedView::now(
            "ended",
            gwt::session_history::SessionNotResumedReason::TooOld,
        ),
    );
    // The output is large, so a page of the conversation leaves it out.
    let page = fixture.history(serde_json::json!({
        "kind": "load_session_history", "request_id": 8, "session_id": "ended",
    }));
    assert!(page["history"].get("output_base64").is_none());
    assert_eq!(
        page["history"]["record"]["not_resumed"]["reason"],
        "too_old"
    );
}

#[test]
fn only_this_projects_sessions_can_be_read_or_continued() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = fixture(temp.path());
    let foreign = temp.path().join("foreign");
    fs::create_dir_all(&foreign).unwrap();
    init_repo(&foreign);
    fixture.stopped_session("foreign", &foreign);

    for id in ["foreign", "missing", "../foreign"] {
        let reply = fixture.history(serde_json::json!({
            "kind": "load_session_history", "request_id": 1, "session_id": id,
        }));
        assert!(reply.get("history").is_none(), "{id}");
        assert!(!reply["error"].as_str().unwrap().is_empty(), "{id}");
        assert_eq!(fixture.write(id, "Go on.")["outcome"], "refused", "{id}");
    }
}

#[test]
fn words_for_a_stopped_agent_start_it_again_or_say_why_not() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = fixture(temp.path());
    let repo = fixture.repo.clone();
    fixture.stopped_session("ended", &repo);

    for text in ["", " \n", "a\0b"] {
        assert_eq!(fixture.write("ended", text)["outcome"], "refused");
    }
    let long = "x".repeat(65 * 1024);
    assert_eq!(fixture.write("ended", &long)["outcome"], "refused");

    // Without a recorded conversation a tool would pick another one.
    let mut silent = fixture.stopped_session("silent", &repo);
    silent.agent_session_id = None;
    silent.save(&fixture.runtime.sessions_dir).unwrap();
    let refused = fixture.write("silent", "Go on.");
    assert_eq!(refused["outcome"], "refused");
    assert!(refused["message"]
        .as_str()
        .unwrap()
        .contains("saved conversation"));

    // The worktree and its branch are both gone.
    let mut gone = fixture.stopped_session("gone", &temp.path().join("gone"));
    gone.branch = "work/gone".into();
    gone.repo_hash = Some(fixture.runtime.test_context().project_key.to_string());
    gone.save(&fixture.runtime.sessions_dir).unwrap();
    assert_eq!(fixture.write("gone", "Go on.")["outcome"], "refused");

    let started = fixture.write("ended", "Go on.\r");
    assert_eq!(started["outcome"], "started", "{started}");
}

#[test]
fn a_stopped_window_takes_its_agent_back_and_a_running_one_refuses_the_restart() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = fixture(temp.path());
    let repo = fixture.repo.clone();
    fixture.stopped_session("ended", &repo);
    let raw_id = {
        let tab = fixture.runtime.tab_mut("tab-1").unwrap();
        let id = tab
            .workspace
            .add_window_with_title(WindowPreset::Agent, "Claude Code", true)
            .id;
        tab.workspace.set_session_id(&id, Some("ended".into()));
        id
    };
    fixture.runtime.register_window("tab-1", &raw_id);
    let window_id = combined_window_id("tab-1", &raw_id);
    fixture
        .runtime
        .set_window_status("tab-1", &raw_id, WindowProcessStatus::Stopped);

    let started = fixture.write("ended", "Go on.");
    assert_eq!(started["outcome"], "started", "{started}");
    assert_eq!(started["window_id"], window_id);
    // The same window is starting, so a second text has no agent to go to.
    assert_eq!(fixture.write("ended", "And this.")["outcome"], "refused");

    let mut active = sample_active_agent_session("tab-1", &window_id);
    active.session_id = "ended".into();
    fixture
        .runtime
        .active_agent_sessions
        .insert(window_id, active);
    fixture
        .runtime
        .set_window_status("tab-1", &raw_id, WindowProcessStatus::Running);
    let refused = fixture.write("ended", "Go on.");
    assert_eq!(refused["outcome"], "refused");
    assert!(refused["message"].as_str().unwrap().contains("running"));
}

#[test]
fn a_folded_entry_of_work_is_unfolded_only_for_this_projects_session() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let native_home = temp.path().join("claude-home");
    let _claude_home = ScopedEnvOverride::set("CLAUDE_CONFIG_DIR", &native_home);
    let mut fixture = fixture(temp.path());
    fixture.stopped_session("ended", &fixture.repo.clone());
    let native = native_home.join("projects/project");
    fs::create_dir_all(&native).unwrap();
    let record = |uuid: &str, role: &str, block: serde_json::Value| {
        serde_json::json!({
            "type": role, "uuid": uuid, "sessionId": "native-ended", "cwd": fixture.repo,
            "message": {"role": role, "content": [block]}
        })
    };
    let records = [
        record("ask", "user", serde_json::json!({"type": "text", "text": "Go"})),
        record(
            "call",
            "assistant",
            serde_json::json!({"type": "tool_use", "id": "step", "name": "Bash",
                "input": {"command": "cargo test"}}),
        ),
        record(
            "back",
            "user",
            serde_json::json!({"type": "tool_result", "tool_use_id": "step", "content": "12 passed"}),
        ),
    ]
    .map(|record| format!("{record}\n"))
    .concat();
    fs::write(native.join("native-ended.jsonl"), records).unwrap();

    let folded = fixture.history(serde_json::json!({
        "kind": "load_session_history", "request_id": 1, "session_id": "ended",
    }));
    let work = &folded["history"]["conversation"]["work"];
    assert_eq!(work[0]["steps"], 1, "{folded}");
    assert_eq!(work[0]["after"], "ask");
    assert_eq!(work[0]["latest"]["title"], "cargo test");
    assert!(!folded.to_string().contains("12 passed"));

    let mut unfold = |session: &str, work: &str| {
        fixture.reply(
            serde_json::json!({
                "kind": "load_session_work", "request_id": 2,
                "session_id": session, "work_id": work,
            }),
            "session_work",
        )
    };
    let open = unfold("ended", "step");
    assert_eq!(open["request_id"], 2);
    assert_eq!(open["work"]["steps"][0]["kind"], "shell");
    assert_eq!(open["work"]["steps"][0]["state"], "done");
    assert_eq!(open["work"]["steps"][0]["output"], "12 passed");
    for (session, work) in [("ended", "gone"), ("missing", "step"), ("../ended", "step")] {
        let refused = unfold(session, work);
        assert!(refused.get("work").is_none(), "{refused}");
        assert!(!refused["error"].as_str().unwrap().is_empty());
    }
}

/// SPEC task-conversation-screen FR-024: a task's records are read off the
/// event loop, and the page hears when the project's messages changed.
#[test]
fn a_task_reads_what_was_put_on_record_about_it() {
    let _env = env_test_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let temp = tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let mut at = fixture(temp.path());
    for (body, owner) in [("ours", "#7"), ("theirs", "#8")] {
        let entry = BoardEntry::new(
            AuthorKind::Agent,
            "codex",
            BoardEntryKind::Decision,
            body,
            None,
            None,
            vec![],
            vec![owner.to_string()],
        );
        post_entry(&at.repo, entry).unwrap();
    }
    let reply = at.reply(
        serde_json::json!({"kind": "load_task_notes", "request_id": 4, "issue_number": 7}),
        "task_notes",
    );
    assert_eq!(reply["request_id"], 4);
    assert_eq!(reply["issue_number"], 7);
    assert_eq!(reply["entries"].as_array().unwrap().len(), 1);
    assert_eq!(reply["entries"][0]["body"], "ours");
    assert!(reply.get("error").is_none() && reply.get("question").is_none());

    // FR-016: the question that waits about this task, answered on its screen.
    let asked = [8, 7].map(|issue| {
        let input = gwt_core::decision_queue::Registration {
            issue: Some(issue),
            kind: Some("product".into()),
            target: Some("tabs".into()),
            question: Some("Which tab comes first?".into()),
            materials: Some("The page has two tabs.".into()),
            options: vec!["Issue".into(), "Logs".into()],
            option_effects: Vec::new(),
            recommendation: Some("Issue".into()),
            against: Some("None found".into()),
            unknowns: Some("None".into()),
            reason: Some("It is read first.".into()),
            session_id: Some("asker".into()),
            from_pm: false,
            ask_for_the_whole: false,
        };
        gwt_core::decision_queue::register(&at.repo, &input)
            .unwrap()
            .item
            .id
    });
    let notes = serde_json::json!({"kind": "load_task_notes", "request_id": 5, "issue_number": 7});
    let reply = at.reply(notes.clone(), "task_notes");
    assert_eq!(reply["question"]["id"], asked[1]);
    assert_eq!(reply["question"]["recommendation"], "Issue");
    let project = at.runtime.project_context_for_root(&at.repo).unwrap();
    let answer = serde_json::json!({"kind": "answer_decision", "id": project.project_key.as_str(),
        "request_id": 6, "decision_id": asked[1], "answer": "1. Issue"});
    let result = at.reply(answer, "decision_result");
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["id"], project.project_key.as_str());
    assert!(at.reply(notes, "task_notes").get("question").is_none());

    let (refreshed, _) = super::super::board::run_board_projection_refresh(
        at.runtime.board_projection_refresh_job(&at.repo),
        Default::default(),
    );
    assert!(at
        .runtime
        .apply_board_projection_refresh(refreshed)
        .iter()
        .any(|event| matches!(event.event, BackendEvent::TaskNotesChanged {})));

    // Questions that cannot be read are not questions that are gone.
    std::fs::write(gwt_core::decision_queue::queue_path(&at.repo), "{").unwrap();
    let reply = at.reply(
        serde_json::json!({"kind": "load_task_notes", "request_id": 7, "issue_number": 7}),
        "task_notes",
    );
    assert_eq!(
        reply["error"], "The questions could not be read.",
        "{reply}"
    );
}

/// SPEC task-conversation-screen FR-029: the user answers what the agents wrote
/// to each other, in the same thread, and the agents that wrote there are named.
#[test]
fn the_user_answers_a_thread_of_the_task_and_its_agents_are_named() {
    let _env = env_test_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let temp = tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let mut at = fixture(temp.path());
    let post = |body: &str, owner: Option<&str>, parent: Option<&str>, session: &str| {
        let mut entry = BoardEntry::new(
            AuthorKind::Agent,
            "codex",
            BoardEntryKind::Status,
            body,
            None,
            parent.map(str::to_string),
            vec![],
            owner.map(str::to_string).into_iter().collect(),
        );
        entry.origin_session_id = Some(session.into());
        entry.audience = vec!["work-of-the-thread".into()];
        let id = entry.id.clone();
        post_entry(&at.repo, entry).unwrap();
        id
    };
    let asked = post("Which color?", Some("#7"), None, "asker");
    let answered = post("Blue, I think.", None, Some(&asked), "helper");
    post("And I agree.", None, Some(&asked), "asker");
    let other = post("Another task", Some("#8"), None, "stranger");

    let answer = |note: &str, text: &str| {
        serde_json::json!({"kind": "reply_to_task_note", "request_id": 3,
            "issue_number": 7, "note_id": note, "text": text})
    };
    let reply = at.reply(answer(&answered, "  Green, please.\n"), "task_note_reply");
    assert!(reply.get("error").is_none(), "{reply}");
    assert_eq!(reply["request_id"], 3);
    assert_eq!(reply["issue_number"], 7);

    let notes = at.reply(
        serde_json::json!({"kind": "load_task_notes", "request_id": 4, "issue_number": 7}),
        "task_notes",
    );
    let entries = notes["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 4, "{notes}");
    let saved = gwt::board_provider::load_snapshot(&at.repo).unwrap();
    let words = saved
        .board
        .entries
        .iter()
        .find(|entry| entry.author_kind == AuthorKind::User)
        .unwrap();
    assert_eq!(words.body, "Green, please.");
    assert_eq!(words.parent_id.as_deref(), Some(answered.as_str()));
    assert_eq!(words.audience, ["work-of-the-thread"]);
    let named: Vec<_> = words.mentions.iter().map(|it| it.target.as_str()).collect();
    assert_eq!(named, ["asker", "helper"]);

    // The agents that rest are told, as they are of a decision.
    let (refreshed, _) = super::super::board::run_board_projection_refresh(
        at.runtime.board_projection_refresh_job(&at.repo),
        Default::default(),
    );
    let told: Vec<_> = refreshed
        .decision_notifications
        .iter()
        .map(|it| (it.entry_id.as_str(), it.session_id.as_str()))
        .collect();
    assert_eq!(told, [(&*words.id, "asker"), (&*words.id, "helper")]);

    for (note, text) in [
        (other.as_str(), "Not this task"),
        ("gone", "Hello"),
        (answered.as_str(), " \n"),
    ] {
        let refused = at.reply(answer(note, text), "task_note_reply");
        assert!(!refused["error"].as_str().unwrap().is_empty(), "{refused}");
    }
    let long = at.reply(
        answer(&answered, &"a".repeat(64 * 1024 + 1)),
        "task_note_reply",
    );
    assert!(long["error"].as_str().unwrap().contains("too long"));
    let saved = gwt::board_provider::load_snapshot(&at.repo).unwrap();
    assert_eq!(saved.board.entries.len(), 5, "a refused answer is not kept");
}

/// SPEC task-conversation-screen FR-030: files go where the agent works, and
/// the words that name them come back for the message.
#[test]
fn files_for_an_agent_are_put_in_its_work_folder() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut at = fixture(temp.path());
    let work = at.repo.clone();
    at.stopped_session("ended", &work);
    let mut gone = at.stopped_session("gone", &work);
    gone.worktree_path = temp.path().join("no-such-folder");
    gone.save(&at.runtime.sessions_dir).unwrap();

    let upload = |name: &str| {
        let (upload_id, path) = at.runtime.attachment_uploads.allocate_path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"the log").unwrap();
        at.runtime
            .attachment_uploads
            .insert(
                upload_id.clone(),
                crate::attachment_upload::UploadedAttachment {
                    path,
                    filename: name.into(),
                    mime_type: None,
                    size: 7,
                },
            )
            .unwrap();
        serde_json::json!({"source": "uploaded", "upload_id": upload_id,
            "filename": name, "size": 7})
    };
    let one = upload("build.log");
    let two = [upload("a.png"), upload("b.png")];
    let lost = upload("lost.txt");
    let ask = |session: &str, files: serde_json::Value| {
        serde_json::json!({"kind": "stage_session_files", "request_id": 9,
            "session_id": session, "files": files})
    };

    let reply = at.reply(ask("ended", serde_json::json!([one])), "session_files");
    assert_eq!(reply["request_id"], 9);
    assert_eq!(reply["session_id"], "ended");
    let prompt = reply["prompt"].as_str().unwrap();
    let path = prompt.strip_prefix("File: ").unwrap().trim_matches('"');
    assert!(path.ends_with("-build.log"), "{prompt}");
    assert_eq!(fs::read(work.join(path)).unwrap(), b"the log");

    let reply = at.reply(ask("ended", serde_json::json!(two)), "session_files");
    assert!(reply["prompt"].as_str().unwrap().starts_with("Files: ["));

    for (session, files, says) in [
        ("gone", serde_json::json!([lost]), "work folder is gone"),
        ("missing", serde_json::json!([]), "could not be read"),
        ("ended", serde_json::json!([]), "Choose a file"),
    ] {
        let refused = at.reply(ask(session, files), "session_files");
        assert!(refused.get("prompt").is_none(), "{refused}");
        assert!(
            refused["error"].as_str().unwrap().contains(says),
            "{refused}"
        );
    }
}

/// SPEC issue-completion-settlement FR-031, FR-032: a page reads what a
/// delivered task waits for, and the user's own check goes to the PM.
#[test]
fn a_page_reads_the_checks_after_a_merge_and_sends_the_users_own() {
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let mut at = fixture(temp.path());
    let ask = |issue: Option<u64>| serde_json::json!({"kind": "load_merged_checks", "request_id": 2, "issue_number": issue});
    let unknown = at.send(ask(None));
    assert!(unknown[0]["error"].as_str().unwrap().contains("not known"));

    let item = |number: u64, state: &str| -> gwt::SchedulerInboxItem {
        serde_json::from_value(serde_json::json!({
            "issue": {"number": number, "title": "List", "labels": [], "state": "open",
                "body": "## Acceptance Criteria\n- [ ] AC-1: reads well (visual)\n"},
            "state": state,
        }))
        .unwrap()
    };
    at.runtime.remember_scheduler_inbox(
        &at.repo,
        &[
            item(7, "awaiting_verification"),
            item(8, "awaiting_verification"),
            item(9, "queued"),
        ],
    );
    let all = at.reply(ask(None), "merged_checks");
    assert_eq!(all["tasks"].as_array().unwrap().len(), 2, "{all}");
    let one = at.reply(ask(Some(7)), "merged_checks");
    assert_eq!(one["request_id"], 2);
    assert_eq!(one["issue_number"], 7);
    assert_eq!(one["tasks"][0]["checks"][0]["by"], "user");
    assert_eq!(one["tasks"][0]["checks"][0]["text"], "reads well");
    let none = at.send(ask(Some(9)));
    assert_eq!(none[0]["tasks"], serde_json::json!([]));
    assert!(none[0].get("error").is_none());

    let report = |text: &str| {
        serde_json::json!({"kind": "report_merged_check", "request_id": 5, "issue_number": 7,
            "criterion_id": "AC-1", "text": text, "works": true})
    };
    for (text, says) in [
        ("reads badly", "changed"),
        ("reads well", "Project Manager"),
    ] {
        let refused = at.send(report(text));
        assert_eq!(refused[0]["kind"], "pane_send_result");
        assert_eq!(refused[0]["request_id"], 5);
        assert_eq!(refused[0]["ok"], false);
        assert!(
            refused[0]["error"].as_str().unwrap().contains(says),
            "{refused:?}"
        );
    }
}

/// issue-window-sole-work-surface FR-072 (AC-069).
#[test]
fn a_note_for_the_agent_is_kept_read_back_and_refused_when_it_is_too_long() {
    let _env = env_test_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let temp = tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let mut at = fixture(temp.path());
    let load = serde_json::json!({"kind": "load_start_note", "request_id": 1, "issue_number": 7});
    let save = |text: &str| serde_json::json!({"kind": "save_start_note", "request_id": 2, "issue_number": 7, "text": text});
    assert!(at.reply(load.clone(), "start_note").get("note").is_none());
    let kept = at.reply(save(" Keep the old shortcut. "), "start_note");
    assert_eq!(kept["request_id"], 2);
    assert_eq!(kept["note"]["text"], "Keep the old shortcut.");
    let refused = at.reply(save(&"x".repeat(2001)), "start_note");
    assert!(refused["error"].as_str().unwrap().contains("2000"));
    assert_eq!(
        at.reply(load, "start_note")["note"]["text"],
        "Keep the old shortcut."
    );
}
