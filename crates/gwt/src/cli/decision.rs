//! `decision.*` — the gwtd decision queue (Issue #7742).
//!
//! Agents register decisions here and nowhere else. The queue belongs to the
//! project, so it survives a stopped or replaced PM; answers are delivered by
//! gwtd to the waiting sessions, never relayed through the PM.

use gwt_core::decision_queue::{self as queue, AnsweredBy, Registration};
use gwt_github::{client::ApiError, SpecOpsError};

use super::CliEnv;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionCommand {
    /// The caller's session identity is taken from the launch environment,
    /// never from the envelope.
    Register(Box<Registration>),
    List {
        issue: Option<u64>,
        include_closed: bool,
    },
    Attach {
        id: String,
    },
    Merge {
        into: String,
        ids: Vec<String>,
    },
    Answer {
        id: String,
        answer: String,
    },
    Defer {
        id: String,
    },
    /// Say where an answer was written down, or why it need not be.
    Record {
        id: String,
        outcome: queue::RecordOutcome,
    },
    /// Take back a decision whose premise is gone.
    Withdraw {
        id: String,
        gone: queue::GonePremise,
        subject: String,
        reason: String,
    },
}

fn failed(error: gwt_core::GwtError) -> SpecOpsError {
    match error {
        gwt_core::GwtError::Config(message) => SpecOpsError::Operation(message),
        other => SpecOpsError::Operation(other.to_string()),
    }
}

/// Closing, bundling and reordering are the PM's first pass (or the user's
/// own direct call). An agent waiting on a decision cannot settle it itself.
fn settle_authority<E: CliEnv>(env: &E, operation: &str) -> Result<AnsweredBy, SpecOpsError> {
    // Without a session the caller is unattributed: an agent shell can unset
    // GWT_SESSION_ID, so this is recorded as a CLI answer, never as the user.
    if super::pm::ambient_session_id().is_none() {
        return Ok(AnsweredBy::Cli);
    }
    if super::pm::caller_is_registered_pm(env.repo_path()) {
        return Ok(AnsweredBy::Pm);
    }
    Err(SpecOpsError::from(ApiError::PermissionDenied {
        message: format!("{operation} requires the registered PM or a direct user CLI call"),
    }))
}

fn render(out: &mut String, value: serde_json::Value) {
    out.push_str(&serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string()));
    out.push('\n');
}

/// Every decision that leaves here for an agent.
fn shown(mut item: queue::DecisionItem) -> serde_json::Value {
    crate::request_task_sharing::people::hide_the_questions(&mut item);
    serde_json::json!(item)
}

pub fn run<E: CliEnv>(
    env: &mut E,
    command: DecisionCommand,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let repo = env.repo_path().to_path_buf();
    match command {
        DecisionCommand::Register(mut registration) => {
            registration.session_id = super::pm::ambient_session_id();
            registration.from_pm = super::pm::caller_is_registered_pm(env.repo_path());
            registration.ask_for_the_whole = true;
            let outcome = queue::register(&repo, &registration).map_err(failed)?;
            render(
                out,
                serde_json::json!({
                    "created": outcome.created,
                    "duplicate_of_existing": !outcome.created,
                    "decision": shown(outcome.item),
                }),
            );
        }
        DecisionCommand::List {
            issue,
            include_closed,
        } => {
            let listed = queue::list(&repo, issue, include_closed).map_err(failed)?;
            let mut decisions: serde_json::Value = listed.into_iter().map(shown).collect();
            for gone in crate::decision_premises::gone(&repo, &[]) {
                for decision in decisions.as_array_mut().into_iter().flatten() {
                    if decision["id"] == gone.id.as_str() {
                        decision["premise_gone"] = gone.why.as_str().into();
                    }
                }
            }
            let waiting = queue::snapshot(&repo).map_err(failed)?.waiting_count;
            let unrecorded: Vec<_> = queue::unrecorded(&repo)
                .map_err(failed)?
                .into_iter()
                .filter(|item| issue.is_none() || item.issue == issue)
                .map(|item| {
                    serde_json::json!({"id": item.id, "issue": item.issue,
                        "question": item.question, "answer": item.answer})
                })
                .collect();
            let mut answer = serde_json::json!({"waiting_count": waiting, "decisions": decisions,
                "not_recorded": unrecorded});
            // Findings are of the whole project. Without one nothing is said.
            if issue.is_none() {
                let audits = gwt_core::pm_audit::load(&repo).map_err(failed)?;
                let findings: Vec<_> = gwt_core::pm_audit::unanswered(&audits)
                    .into_iter()
                    .map(|(_, finding)| finding)
                    .collect();
                if !findings.is_empty() {
                    answer["audit_findings"] = serde_json::json!({
                        "note": crate::pm_audit::NOT_AN_INSTRUCTION,
                        "answer_with": "pm.audit.reply (finding, outcome: fixed or disputed, text)",
                        "findings": findings,
                    });
                }
            }
            render(out, answer);
        }
        DecisionCommand::Attach { id } => {
            let session = super::pm::ambient_session_id().unwrap_or_default();
            let decision = queue::attach(&repo, &id, &session).map_err(failed)?;
            render(out, serde_json::json!({"decision": shown(decision)}));
        }
        DecisionCommand::Merge { into, ids } => {
            settle_authority(env, "decision.merge")?;
            let decision = queue::merge(&repo, &into, &ids).map_err(failed)?;
            render(out, serde_json::json!({"decision": shown(decision)}));
        }
        DecisionCommand::Answer { id, answer } => {
            let by = settle_authority(env, "decision.answer")?;
            if by == AnsweredBy::Pm && queue::is_for_the_user(&repo, &id).map_err(failed)? {
                return Err(SpecOpsError::from(ApiError::PermissionDenied {
                    message: format!(
                        "decision {id} asks what the product should be, so only a person answers it; it stays open. Tell the user it is waiting"
                    ),
                }));
            }
            let decision = queue::answer(&repo, &id, &answer, by).map_err(failed)?;
            render(
                out,
                serde_json::json!({
                    "decision": shown(decision),
                    "delivery": "gwtd delivers the answer to each waiting session",
                }),
            );
        }
        DecisionCommand::Record { id, outcome } => {
            // The agent that waited for the answer writes it into its Issue.
            let waiter = super::pm::ambient_session_id()
                .filter(|_| !super::pm::caller_is_registered_pm(env.repo_path()));
            // Moved to another account, it is another session by now.
            let sessions = gwt_core::paths::gwt_sessions_dir();
            let waited = waiter.map(|own| {
                move |id: &str| id == own || gwt_agent::session_continues(&sessions, &own, id)
            });
            let waited = waited
                .as_ref()
                .map(|waited| waited as &dyn Fn(&str) -> bool);
            let decision = queue::record(&repo, &id, outcome, waited).map_err(failed)?;
            render(out, serde_json::json!({"decision": shown(decision)}));
        }
        DecisionCommand::Withdraw {
            id,
            gone,
            subject,
            reason,
        } => {
            let by = settle_authority(env, "decision.withdraw")?;
            let decision =
                queue::withdraw(&repo, &id, gone, &subject, &reason, by).map_err(failed)?;
            let waiting = queue::snapshot(&repo).map_err(failed)?.waiting_count;
            render(
                out,
                serde_json::json!({
                    "waiting_count": waiting,
                    "decision": shown(decision),
                    "delivery": "gwtd tells each waiting session that the decision is withdrawn",
                }),
            );
        }
        DecisionCommand::Defer { id } => {
            settle_authority(env, "decision.defer")?;
            let decision = queue::defer(&repo, &id).map_err(failed)?;
            let waiting = queue::snapshot(&repo).map_err(failed)?.waiting_count;
            render(
                out,
                serde_json::json!({"waiting_count": waiting, "decision": shown(decision)}),
            );
        }
    }
    Ok(0)
}

/// What an agent reads when it calls `operation`.
#[cfg(test)]
pub(crate) fn operate_for_test(
    repo: &std::path::Path,
    operation: &str,
    params: &serde_json::Value,
) -> String {
    let command = super::json_envelope::parse_operation(operation, params).unwrap();
    let mut env = super::TestEnv::new(repo.to_path_buf());
    let (code, output) = super::run_collect(&mut env, command)
        .unwrap_or_else(|error| panic!("{operation} {params}: {error:?}"));
    assert_eq!(code, 0, "{output}");
    output
}

#[cfg(test)]
mod tests {
    use crate::cli::env::TestEnv;
    use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};
    use serde_json::{json, Value};
    use std::path::Path;

    fn env_lock() -> gwt_core::test_support::EnvLockGuard {
        crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn invoke(repo: &Path, operation: &str, params: Value) -> Result<Value, String> {
        let command = crate::cli::json_envelope::parse_operation(operation, &params)
            .map_err(|error| format!("{error:?}"))?;
        let (code, output) =
            crate::cli::run_collect(&mut TestEnv::new(repo.to_path_buf()), command)
                .map_err(|error| error.to_string())?;
        assert_eq!(code, 0, "{output}");
        Ok(serde_json::from_str(&output).unwrap())
    }

    fn product(target: &str) -> Value {
        json!({
            "issue": 7742, "kind": "product", "target": target,
            "question": "Which storage should the queue use?",
            "materials": "Both options pass the existing tests.",
            "options": ["Keep JSON", "Move to SQLite"],
            "option_effects": ["Nothing changes.", "One file fewer."],
            "recommendation": "Keep JSON",
            "reason": "The next version waits for it.",
            "against": "One file grows with every decision.",
            "unknowns": "How large it gets in a year.",
        })
    }

    fn register_pm(repo: &Path, session_id: &str) {
        use crate::pm_registry::{self, PmPrefs, PmRegistration};
        pm_registry::save_pm_prefs(
            &pm_registry::pm_prefs_path_for_repo_path(repo),
            &PmPrefs {
                registration: Some(PmRegistration {
                    session_id: session_id.into(),
                    agent_id: "codex".into(),
                    worktree_path: repo.display().to_string(),
                    created_at: None,
                    consecutive_crashes: 0,
                    next_not_before: None,
                }),
                ..PmPrefs::default()
            },
        )
        .unwrap();
    }

    /// AC-1: the typed operation registers a decision, refuses one that lacks
    /// a required field, and returns the existing decision for a duplicate.
    /// pm-evaluation-and-audit FR-019 to FR-021.
    #[test]
    fn a_finding_of_an_audit_reaches_the_pm_and_only_the_pm_answers_it() {
        use gwt_core::{pm_audit as audit, timestamp::UtcTimestamp};
        let _env = env_lock();
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        register_pm(&repo, "pm-a");
        let list = || invoke(&repo, "decision.list", json!({})).unwrap();
        assert!(list().get("audit_findings").is_none());

        let now = UtcTimestamp::now();
        let piece = |text: &str| audit::Evidence {
            label: "A record".into(),
            at: Some(now),
            text: text.into(),
        };
        let finding = audit::Finding {
            id: "f-1".into(),
            kind: audit::FindingKind::SaidDoneButIsNot,
            about: piece("#7 is done."),
            evidence: vec![piece("#7 is open.")],
            what: "It was not done.".into(),
            should: "Wait for the merge.".into(),
        };
        let checked = audit::Audit {
            id: "a-1".into(),
            at: now,
            why: audit::Why::Day,
            tool: "Codex".into(),
            model: None,
            same_tool: false,
            from: now,
            until: now,
            records: 2,
            left: 0,
            dropped: 0,
            input_tokens: None,
            output_tokens: None,
            findings: vec![finding],
        };
        audit::save(&repo, checked).unwrap();
        let told = &list()["audit_findings"];
        assert_eq!(told["findings"][0]["id"], "f-1");
        assert!(told["note"].as_str().unwrap().contains("no instruction"));
        let of_an_issue = invoke(&repo, "decision.list", json!({"issue": 7})).unwrap();
        assert!(of_an_issue.get("audit_findings").is_none());

        let reply = |outcome: &str| {
            let params = json!({"finding": "f-1", "outcome": outcome, "text": "It was merged."});
            invoke(&repo, "pm.audit.reply", params)
        };
        let agent = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "agent-a");
        assert!(reply("disputed").unwrap_err().contains("registered PM"));
        drop(agent);
        let _pm = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-a");
        assert!(reply("ignored").is_err());
        assert_eq!(reply("disputed").unwrap()["state"], "waits_for_user");
        assert!(reply("fixed").unwrap_err().contains("answered already"));
        let asked = list();
        assert!(asked.get("audit_findings").is_none());
        let id = asked["decisions"][0]["id"].clone();
        let answer = json!({"id": id, "answer": "The Project Manager is right"});
        assert!(invoke(&repo, "decision.answer", answer).is_err());
        let taken_back = json!({"id": id, "gone": "expired", "subject": "today", "reason": "Old."});
        assert!(invoke(&repo, "decision.withdraw", taken_back).is_err());

        let read = invoke(&repo, "pm.audit.read", json!({})).unwrap();
        assert_eq!(read["changed_outside"], false);
        assert_eq!(read["audits"][0]["why"], "day");
        assert_eq!(read["audits"][0]["states"][0]["state"], "waits_for_user");
        assert_eq!(read["audits"][0]["states"][0]["important"], true);
    }

    #[test]
    fn register_validates_required_fields_and_refuses_a_duplicate() {
        let _lock = env_lock();
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let _agent = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "agent-a");

        let error = invoke(&repo, "decision.register", json!({"issue": 7742})).unwrap_err();
        for field in ["kind", "target", "question", "materials"] {
            assert!(error.contains(field), "{field} missing from: {error}");
        }
        let mut no_choices = product("storage");
        no_choices["options"] = json!([]);
        no_choices["option_effects"] = json!([]);
        let error = invoke(&repo, "decision.register", no_choices).unwrap_err();
        assert!(error.contains("options"), "{error}");
        assert_eq!(
            invoke(&repo, "decision.list", json!({})).unwrap()["decisions"],
            json!([])
        );

        // One the user could not understand goes back, and is asked as it is
        // before it is lost (FR-037).
        for attempt in ["first", "second"] {
            let mut thin = product("storage");
            thin["reason"] = json!("");
            let error = invoke(&repo, "decision.register", thin).unwrap_err();
            assert!(error.contains("reason (why"), "{attempt}: {error}");
        }

        // What reaches the user says what speaks against it and what nobody
        // knows yet (FR-031); saying so in words is enough.
        for field in ["against", "unknowns"] {
            let mut one_sided = product("storage");
            one_sided[field] = json!("  ");
            let error = invoke(&repo, "decision.register", one_sided).unwrap_err();
            assert!(error.contains(field), "{error}");
            assert!(error.contains("found nothing"), "{error}");
        }
        assert_eq!(
            invoke(&repo, "decision.list", json!({})).unwrap()["decisions"],
            json!([])
        );

        let first = invoke(&repo, "decision.register", product("Queue storage")).unwrap();
        assert_eq!(first["created"], true);
        assert_eq!(
            (
                &first["decision"]["against"],
                &first["decision"]["unknowns"]
            ),
            (
                &json!("One file grows with every decision."),
                &json!("How large it gets in a year.")
            )
        );
        assert_eq!(
            first["decision"]["waiters"],
            json!([{"role": "session", "session_id": "agent-a"}])
        );
        // The session identity is never taken from the envelope.
        let mut forged = product("Queue storage");
        forged["session_id"] = json!("someone-else");
        assert!(invoke(&repo, "decision.register", forged).is_err());

        let _other = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "agent-b");
        let second = invoke(&repo, "decision.register", product(" queue  STORAGE ")).unwrap();
        assert_eq!(second["created"], false);
        assert_eq!(second["duplicate_of_existing"], true);
        assert_eq!(second["decision"]["id"], first["decision"]["id"]);
        assert_eq!(second["decision"]["waiters"].as_array().unwrap().len(), 2);

        let listed = invoke(&repo, "decision.list", json!({"issue": 7742})).unwrap();
        assert_eq!(listed["waiting_count"], 1);
        assert_eq!(listed["decisions"].as_array().unwrap().len(), 1);
        assert_eq!(
            invoke(&repo, "decision.list", json!({"issue": 1})).unwrap()["decisions"],
            json!([])
        );
    }

    /// Issue #9174 AC-3: the question a PM registers waits once, with its
    /// options, and the answer goes to whichever PM is registered by then. It
    /// needs no Issue; an agent's question still does.
    #[test]
    fn a_pm_question_waits_once_and_its_answer_goes_to_the_pm() {
        use gwt_core::decision_queue::{self as queue, AnsweredBy, Waiter};
        let _lock = env_lock();
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        register_pm(&repo, "pm-a");
        let mut question = product("Release day");
        question.as_object_mut().unwrap().remove("issue");

        let agent = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "agent-a");
        let error = invoke(&repo, "decision.register", question.clone()).unwrap_err();
        assert!(error.contains("issue"), "{error}");
        drop(agent);

        let pm = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-a");
        let first = invoke(&repo, "decision.register", question.clone()).unwrap();
        let again = invoke(&repo, "decision.register", question).unwrap();
        assert_eq!(
            (&first["created"], &again["created"]),
            (&json!(true), &json!(false))
        );
        drop(pm);
        let waiting = queue::snapshot(&repo).unwrap();
        assert_eq!(waiting.waiting_count, 1);
        assert_eq!(waiting.items[0].options, ["Keep JSON", "Move to SQLite"]);
        assert_eq!(waiting.items[0].waiters, [Waiter::Pm]);

        // Another PM took over before the user answered.
        register_pm(&repo, "pm-b");
        let id = first["decision"]["id"].as_str().unwrap();
        queue::answer(&repo, id, "Keep JSON", AnsweredBy::User).unwrap();
        let deliveries = queue::pending_deliveries(&repo).unwrap();
        assert_eq!(deliveries.len(), 1);
        assert_eq!(deliveries[0].waiter, Waiter::Pm);
        assert!(deliveries[0].message.contains("Keep JSON"));
        let kept = queue::list(&repo, None, true).unwrap();
        assert_eq!(kept[0].answer.as_ref().unwrap().text, "Keep JSON");
    }

    /// Item 158: the PM closes what it can answer and bundles duplicates; a
    /// waiting agent can attach but cannot settle a decision itself.
    #[test]
    fn only_the_pm_or_the_user_settles_and_bundles_decisions() {
        let _lock = env_lock();
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        register_pm(&repo, "pm-a");
        let agent = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "agent-a");
        let kept = invoke(&repo, "decision.register", product("storage")).unwrap();
        let bundled = invoke(&repo, "decision.register", product("persistence")).unwrap();
        let (kept, bundled) = (
            kept["decision"]["id"].as_str().unwrap().to_owned(),
            bundled["decision"]["id"].as_str().unwrap().to_owned(),
        );
        for (operation, params) in [
            (
                "decision.answer",
                json!({"id": kept, "answer": "Keep JSON"}),
            ),
            ("decision.merge", json!({"into": kept, "ids": [bundled]})),
            ("decision.defer", json!({"id": kept})),
            (
                "decision.withdraw",
                json!({"id": kept, "gone": "issue_closed", "subject": "#7742", "reason": "Done"}),
            ),
        ] {
            let error = invoke(&repo, operation, params).unwrap_err();
            assert!(error.contains("requires the registered PM"), "{error}");
        }
        drop(agent);

        let pm = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-a");
        let deferred = invoke(&repo, "decision.defer", json!({"id": bundled})).unwrap();
        assert_eq!(deferred["waiting_count"], 2, "deferring is not a decision");
        let merged = invoke(
            &repo,
            "decision.merge",
            json!({"into": kept, "ids": [bundled]}),
        )
        .unwrap();
        assert_eq!(merged["decision"]["id"], kept.as_str());
        // What the product should be is the user's to say.
        let refused = invoke(
            &repo,
            "decision.answer",
            json!({"id": kept, "answer": "Keep JSON"}),
        )
        .unwrap_err();
        assert!(refused.contains("only a person answers it"), "{refused}");
        let open = invoke(&repo, "decision.list", json!({"issue": 7742})).unwrap();
        assert_eq!(open["waiting_count"], 1, "{open}");
        gwt_core::decision_queue::answer(
            &repo,
            &kept,
            "Keep JSON",
            gwt_core::decision_queue::AnsweredBy::User,
        )
        .unwrap();
        drop(pm);

        // How it is built stays the PM's.
        let agent = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "agent-b");
        let mut technical = product("index format");
        technical["kind"] = json!("technical");
        let technical = invoke(&repo, "decision.register", technical).unwrap()["decision"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        drop(agent);
        let pm = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-a");
        let answered = invoke(
            &repo,
            "decision.answer",
            json!({"id": technical, "answer": "B-tree"}),
        )
        .unwrap();
        assert_eq!(answered["decision"]["status"], "answered");
        assert_eq!(answered["decision"]["answer"]["by"], "pm");
        drop(pm);

        // Where the answer is written: the waiting agent says it, another one
        // cannot, and the list names what is left.
        let listed = || invoke(&repo, "decision.list", json!({})).unwrap()["not_recorded"].clone();
        assert_eq!(listed()[0]["id"], kept.as_str());
        for (session, params, refusal) in [
            (
                "agent-b",
                json!({"id": kept, "place": "#7742"}),
                "waited for it",
            ),
            ("agent-a", json!({"id": kept}), "either place"),
            (
                "agent-a",
                json!({"id": kept, "place": "#7742", "unneeded": "Known"}),
                "either place",
            ),
        ] {
            let _agent = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, session);
            let error = invoke(&repo, "decision.record", params).unwrap_err();
            assert!(error.contains(refusal), "{error}");
        }
        let agent = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "agent-a");
        // It waited on the card that was bundled into this one.
        let recorded = invoke(
            &repo,
            "decision.record",
            json!({"id": bundled, "place": "#7742 and the decision-queue spec"}),
        )
        .unwrap();
        assert_eq!(recorded["decision"]["id"], kept.as_str());
        assert_eq!(listed(), json!([]));
        drop(agent);
        // At its limit it went on with another account, as another session.
        let mut next = gwt_agent::Session::new(&repo, "work", gwt_agent::AgentId::ClaudeCode);
        next.restore_source_session_id = Some("agent-a".into());
        next.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let agent = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, &next.id);
        let place = json!({"id": kept, "place": "#7742"});
        invoke(&repo, "decision.record", place.clone()).unwrap();
        // gwt started again, and opened that session under its own id.
        next.carried_on_from = next.carries_on();
        next.restore_source_session_id = Some(next.id.clone());
        next.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        invoke(&repo, "decision.record", place).unwrap();
        drop(agent);

        // A session that asks later reads the recorded answer.
        let _late = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "agent-c");
        let attached = invoke(&repo, "decision.attach", json!({"id": bundled})).unwrap();
        assert_eq!(attached["decision"]["answer"]["text"], "Keep JSON");
        let all = invoke(
            &repo,
            "decision.list",
            json!({"issue": 7742, "include_closed": true}),
        )
        .unwrap();
        assert_eq!(all["waiting_count"], 0);
        let _pm = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-a");
        let open = invoke(&repo, "decision.register", product("format")).unwrap();
        // What it asked about is over: the list says so, and the card waits on.
        let entry =
            crate::issue_cache::issue_cache_root_for_repo_path_or_detached(&repo).join("7742");
        std::fs::create_dir_all(&entry).unwrap();
        std::fs::write(entry.join("meta.json"), r#"{"state":"closed"}"#).unwrap();
        let marked = invoke(&repo, "decision.list", json!({})).unwrap();
        assert_eq!(marked["waiting_count"], 1);
        assert_eq!(
            marked["decisions"][0]["premise_gone"],
            "Issue #7742 is closed"
        );
        let withdraw = |gone: &str| {
            invoke(
                &repo,
                "decision.withdraw",
                json!({"id": open["decision"]["id"], "gone": gone, "subject": "#7742", "reason": "Closed"}),
            )
        };
        for not_a_premise in ["unimportant", "report_closed"] {
            let error = withdraw(not_a_premise).unwrap_err();
            assert!(error.contains("params.gone must be"), "{error}");
        }
        let withdrawn = withdraw("issue_closed").unwrap();
        assert_eq!(withdrawn["waiting_count"], 0);
        assert_eq!(withdrawn["decision"]["status"], "withdrawn");
        assert_eq!(all["decisions"].as_array().unwrap().len(), 3);
        assert!(invoke(&repo, "decision.attach", json!({})).is_err());
        assert!(invoke(
            &repo,
            "decision.answer",
            json!({"id": "missing", "answer": "x"})
        )
        .is_err());
    }

    /// A call without an agent session may settle a decision, but it is
    /// recorded as an unattributed CLI answer, never as the user (Issue #8083).
    #[test]
    fn a_direct_user_call_answers_as_the_user() {
        let _lock = env_lock();
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let agent = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "agent-a");
        let id = invoke(&repo, "decision.register", product("storage")).unwrap()["decision"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        drop(agent);
        let _user = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
        // Without a session there is nobody to resume, so nothing is registered.
        assert!(invoke(&repo, "decision.register", product("other")).is_err());
        let answered = invoke(
            &repo,
            "decision.answer",
            json!({"id": id, "answer": "Keep JSON"}),
        )
        .unwrap();
        assert_eq!(answered["decision"]["answer"]["by"], "cli");
    }

    #[test]
    fn no_operation_prints_the_questions_of_a_person() {
        let _lock = env_lock();
        let temp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "worker-1");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let scope = gwt_core::pm_authorization::OperationScope {
            operation: "pm.team_question.person".into(),
            params_sha256: "0".into(),
        };
        let card = gwt_core::decision_queue::register_start_question(
            &repo,
            &gwt_core::decision_queue::StartQuestion {
                scope: &scope,
                issue: None,
                target: "Questions from mio's PM",
                question: "?",
                materials: "Which port?",
                options: &["Yes", "No"],
                reason: "-",
            },
        )
        .unwrap();
        let listed = invoke(&repo, "decision.list", json!({}))
            .unwrap()
            .to_string();
        assert!(!listed.contains("Which port"));
        let shown = invoke(&repo, "decision.attach", json!({"id": card.id}))
            .unwrap()
            .to_string();
        assert!(!shown.contains("Which port"), "{shown}");
        drop(_session);
        for (operation, params) in [
            ("decision.defer", json!({"id": card.id})),
            ("decision.answer", json!({"id": card.id, "answer": "No"})),
        ] {
            let shown = invoke(&repo, operation, params).unwrap().to_string();
            assert!(!shown.contains("Which port"), "{operation}: {shown}");
        }
    }
}
