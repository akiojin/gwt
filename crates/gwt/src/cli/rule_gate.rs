//! The user's rules where gwt can keep them itself: an operation that a rule
//! names does not run for an agent or the PM (pm-agent FR-3431-R9). A rule
//! only ever holds back. `go_ahead` is not read here at all.

use std::path::Path;

use gwt_core::{
    decision_queue::Waiter,
    pm_authorization::{self as authority, HeldAnswer, HeldStep},
    user_rule::{self, Rule, RuleKind},
};
use serde_json::{json, Value};

/// The answer to a call that a rule holds back. `None` lets it go on to
/// everything else that decides about it.
pub(super) fn held_back(operation: &str, params: &Value, repo_path: &Path) -> Option<Value> {
    // This one hands another operation on, which is asked for again when it runs.
    let (acts, params, takes_it) = if operation == "pm.operation.execute" {
        (params["operation"].as_str()?, &params["params"], false)
    } else {
        (operation, params, true)
    };
    // Any spelling of an operation is the same step.
    let acts = super::operation_catalog::find(acts).map_or(acts, |known| known.name);
    user_rule::act_words(acts)?;
    // A person at their own terminal made the rule and is not held by it.
    if !super::deletion_approval::needed() {
        return None;
    }
    let repo = gwt_core::paths::resolve_current_worktree_root(repo_path);
    // Work on another project follows its rules as well as those of this one.
    let other = params["project_root"]
        .as_str()
        .filter(|root| !root.trim().is_empty())
        .map(|root| gwt_core::paths::resolve_current_worktree_root(Path::new(root)))
        .filter(|root| *root != repo);
    let refusal = |code: &str, message: String| {
        json!({
            "ok": false, "operation": operation, "exit_code": 2,
            "error_category": "permission", "error_code": code, "error": message,
        })
    };
    let held = std::iter::once(&repo)
        .chain(&other)
        .map(|repo| user_rule::held(repo, acts))
        .collect::<gwt_core::Result<Vec<_>>>()
        .map(|rules| rules.into_iter().flatten().min_by_key(|rule| rule.kind));
    let rule = match held {
        Ok(None) => return None,
        Ok(Some(rule)) => rule,
        Err(error) => {
            return Some(refusal(
                "RULES_UNAVAILABLE",
                format!("Nothing ran. The user's rules could not be read ({error}), and one of them may be about this step. Tell the user that gwt's settings, under PM > Rules, show the file and the way out. Do not touch the file yourself, and do not look for another way to the same result."),
            ))
        }
    };
    if rule.kind == RuleKind::Never {
        return Some(refusal(
            "RULE_SAYS_NEVER",
            format!("Nothing ran. The user's rule says never: \"{}\". Do not look for another way to the same result. If the work cannot go on without it, say so to the user.", rule.text),
        ));
    }
    // It asks for this exact run already.
    if authority::needs_confirmation(acts) {
        return None;
    }
    match ask(&repo, acts, params, &rule, takes_it) {
        Ok(HeldAnswer::Allowed) => None,
        Ok(HeldAnswer::Waiting(id)) => {
            let mut answer = refusal(
                "RULE_ASKS_FIRST",
                format!("Nothing ran. The user's rule asks them first: \"{}\". They have a card for exactly this step, and the answer comes to this session. Go on with work that does not hang on it; when nothing is left, you may stop and wait. After they allow it, call the operation again with the same params. Do not look for another way to the same result.", rule.text),
            );
            answer["decision_id"] = id.into();
            Some(answer)
        }
        Ok(HeldAnswer::Declined(id)) => {
            let mut answer = refusal(
                "RULE_DECLINED",
                "Nothing ran. The user did not allow this step. Do not ask for the same one again, and do not look for another way to the same result.".into(),
            );
            answer["decision_id"] = id.into();
            Some(answer)
        }
        Err(error) => Some(refusal("RULE_ASKS_FIRST", format!("Nothing ran. The user's rule asks them first: \"{}\", and gwt could not ask by itself: {error}", rule.text))),
    }
}

fn ask(
    repo: &Path,
    operation: &str,
    params: &Value,
    rule: &Rule,
    takes_it: bool,
) -> std::io::Result<HeldAnswer> {
    let caller = super::pm::ambient_session_id().ok_or_else(|| {
        std::io::Error::other(
            "the calling session has no identity, so its answer could not reach it",
        )
    })?;
    let from_pm = super::pm::session_is_registered_pm(repo, &caller);
    let issue = (!from_pm)
        .then(|| crate::criteria_notice::load_session(&caller))
        .flatten()
        .and_then(|session| session.linked_issue_number);
    authority::ask_for_held_step(
        repo,
        &HeldStep {
            operation,
            params,
            caller: &caller,
            waiter: if from_pm {
                Waiter::Pm
            } else {
                Waiter::Session {
                    session_id: caller.clone(),
                }
            },
            issue,
            rule,
            takes_it,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_agent::GWT_SESSION_ID_ENV;
    use gwt_core::{
        decision_queue::{self as queue, AnsweredBy},
        test_support::{ScopedEnvOverride, ScopedGwtHome},
        user_rule::{set_in_settings, RuleScope},
    };

    struct Project {
        home: tempfile::TempDir,
        _home: ScopedGwtHome,
        _agent: ScopedEnvOverride,
    }

    impl Project {
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let scoped = ScopedGwtHome::set(home.path());
            Self {
                home,
                _home: scoped,
                _agent: ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "agent-1"),
            }
        }

        fn repo(&self, name: &str) -> std::path::PathBuf {
            let repo = self.home.path().join(name);
            std::fs::create_dir_all(&repo).unwrap();
            repo
        }
    }

    fn set(repo: &Path, scope: RuleScope, kind: RuleKind, stops: &[&str]) {
        let stops: Vec<String> = stops.iter().map(|stop| (*stop).into()).collect();
        let rule = Rule::new(kind, "The words of the rule", &stops).unwrap();
        set_in_settings(&scope.path(repo), &rule, None).unwrap();
    }

    fn code(held: &Option<Value>) -> &str {
        held.as_ref()
            .map_or("runs", |held| held["error_code"].as_str().unwrap())
    }

    /// AC-R9-4: every spelling of the step, and every way there is to it.
    #[test]
    fn a_never_rule_refuses_the_step_however_it_is_called() {
        let project = Project::new();
        let repo = project.repo("repo");
        let none = json!({});
        let close = json!({"number": 7});
        assert_eq!(code(&held_back("issue.close", &close, &repo)), "runs");
        let stops = ["issue.close", "pane.close", "scheduler.stop"];
        set(&repo, RuleScope::Project, RuleKind::Never, &stops);
        for operation in [
            "issue.close",
            "issue.settle",
            "pane.stop",
            "scheduler.stop",
            "issue.monitor.stop",
        ] {
            let held = held_back(operation, &close, &repo);
            assert_eq!(code(&held), "RULE_SAYS_NEVER", "{operation}");
            let held = held.unwrap();
            assert_eq!(
                (&held["ok"], &held["exit_code"]),
                (&json!(false), &json!(2))
            );
            assert!(held["error"]
                .as_str()
                .unwrap()
                .contains("The words of the rule"));
            let handed_on = json!({"operation": operation, "params": close});
            let held = held_back("pm.operation.execute", &handed_on, &repo);
            assert_eq!(code(&held), "RULE_SAYS_NEVER", "{operation}");
        }
        for operation in ["issue.view", "issue.comment", "decision.register"] {
            assert_eq!(code(&held_back(operation, &none, &repo)), "runs");
        }
        assert!(queue::list(&repo, None, false).unwrap().is_empty());

        // Another project's rules hold for work on it.
        let other = project.repo("other");
        let on_it = json!({"number": 7, "project_root": repo});
        assert_eq!(code(&held_back("issue.close", &close, &other)), "runs");
        assert_eq!(
            code(&held_back("issue.close", &on_it, &other)),
            "RULE_SAYS_NEVER"
        );

        // The person at their own terminal is not held by their rule.
        let _person = ScopedEnvOverride::unset(GWT_SESSION_ID_ENV);
        assert_eq!(code(&held_back("issue.close", &close, &repo)), "runs");
    }

    /// AC-R9-4: the call that asks again after the yes runs, once.
    #[test]
    fn an_ask_first_rule_lets_the_step_through_once_after_the_yes() {
        let project = Project::new();
        let repo = project.repo("repo");
        set(
            &repo,
            RuleScope::EveryProject,
            RuleKind::AskFirst,
            &["issue.close"],
        );
        let close = json!({"number": 7});
        let call = |env: &mut crate::cli::TestEnv, params: &Value| {
            env.stdout.clear();
            env.stdin = json!({"schema_version": 1, "operation": "issue.close", "params": params})
                .to_string();
            crate::cli::json_envelope::dispatch(env, "gwtd");
            serde_json::from_slice::<Value>(&env.stdout).unwrap()
        };
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let held = call(&mut env, &close);
        assert_eq!(held["error_code"], "RULE_ASKS_FIRST", "{held}");
        let id = held["decision_id"].as_str().unwrap().to_string();
        assert_eq!(call(&mut env, &close)["decision_id"], id.as_str());
        let card = queue::list(&repo, None, false).unwrap().remove(0);
        assert!(card.confirms.is_some());
        queue::answer(&repo, &id, &card.options[0], AnsweredBy::User).unwrap();

        let other = call(&mut env, &json!({"number": 8}));
        assert_eq!(other["error_code"], "RULE_ASKS_FIRST", "one yes, one step");
        // Handing it on does not spend the yes.
        let handed_on = json!({"operation": "issue.close", "params": close});
        assert_eq!(
            code(&held_back("pm.operation.execute", &handed_on, &repo)),
            "runs"
        );
        let ran = call(&mut env, &close);
        assert!(
            !ran["error_code"].as_str().unwrap_or("").starts_with("RULE"),
            "{ran}"
        );
        let again = call(&mut env, &close);
        assert_eq!(again["error_code"], "RULE_ASKS_FIRST", "{again}");
        let id = again["decision_id"].as_str().unwrap();
        queue::answer(&repo, id, &card.options[1], AnsweredBy::User).unwrap();
        assert_eq!(call(&mut env, &close)["error_code"], "RULE_DECLINED");

        // Only the user's own yes counts.
        let asked = call(&mut env, &json!({"number": 9}));
        let id = asked["decision_id"].as_str().unwrap();
        queue::answer(&repo, id, &card.options[0], AnsweredBy::Pm).unwrap();
        assert_eq!(
            call(&mut env, &json!({"number": 9}))["error_code"],
            "RULE_DECLINED"
        );
    }

    /// AC-R9-4: a rule only holds back. One that lets go ahead opens nothing,
    /// and one that cannot be read lets nothing through.
    #[test]
    fn a_rule_never_opens_what_gwt_keeps_closed() {
        let project = Project::new();
        let repo = project.repo("repo");
        let refused = |repo: &Path| {
            let mut env = crate::cli::TestEnv::new(repo.to_path_buf());
            env.stdin = json!({"schema_version": 1, "operation": "pr.auto_merge.enable",
                "params": {"number": 7, "reviewed_head_sha": "a".repeat(40)}})
            .to_string();
            let exit = crate::cli::json_envelope::dispatch(&mut env, "gwtd");
            let answer: Value = serde_json::from_slice(&env.stdout).unwrap();
            (exit, answer["error"].clone())
        };
        let before = refused(&repo);
        assert_ne!(before.0, 0);
        set(&repo, RuleScope::Project, RuleKind::GoAhead, &[]);
        assert_eq!(refused(&repo), before);

        // gwt asks for this one itself, for exactly this run.
        let asks = "worktree.remove_merged";
        assert!(authority::needs_confirmation(asks));
        set(&repo, RuleScope::Project, RuleKind::AskFirst, &[asks]);
        assert_eq!(code(&held_back(asks, &json!({}), &repo)), "runs");
        assert!(
            queue::list(&repo, None, false).unwrap().is_empty(),
            "one card is enough"
        );
        set(&repo, RuleScope::Project, RuleKind::Never, &[asks]);
        assert_eq!(code(&held_back(asks, &json!({}), &repo)), "RULE_SAYS_NEVER");

        let broken = RuleScope::EveryProject.path(&repo);
        std::fs::create_dir_all(broken.parent().unwrap()).unwrap();
        std::fs::write(broken, b"broken").unwrap();
        for operation in ["pr.close", asks] {
            let held = held_back(operation, &json!({}), &repo);
            assert_eq!(code(&held), "RULES_UNAVAILABLE");
            assert!(held.unwrap()["error"]
                .as_str()
                .unwrap()
                .contains("PM > Rules"));
        }
        assert_eq!(code(&held_back("issue.view", &json!({}), &repo)), "runs");

        // Rules whose record is gone hold back the same, elsewhere too.
        let other = project.repo("other");
        std::fs::remove_file(RuleScope::EveryProject.path(&repo)).unwrap();
        assert_eq!(code(&held_back("pr.close", &json!({}), &other)), "runs");
        set(&repo, RuleScope::EveryProject, RuleKind::Never, &[asks]);
        std::fs::remove_file(RuleScope::EveryProject.path(&repo)).unwrap();
        assert_eq!(
            code(&held_back("pr.close", &json!({}), &other)),
            "RULES_UNAVAILABLE"
        );
    }

    /// What a rule may name is an operation gwt has, under its own name.
    #[test]
    fn every_step_a_rule_can_name_is_in_the_catalog() {
        for operation in user_rule::stoppable() {
            let known = crate::cli::operation_catalog::find(operation).map(|known| known.name);
            assert_eq!(known, Some(operation));
        }
    }
}
