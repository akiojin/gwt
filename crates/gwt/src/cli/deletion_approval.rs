//! The approval a PM needs before it deletes folders or branches
//! (gui-gwtd-operation-parity FR-025).
//!
//! `worktree.remove_merged` and `branch.prune_merged` run where they are
//! called, not in the running gwt, so they ask here. One card names every
//! folder and branch. The approval holds for exactly that list: what is in use,
//! unsaved or new since then makes gwt ask again instead of deleting.

use std::path::{Path, PathBuf};

use gwt_core::pm_authorization::{
    self as authority, Attempt, ConfirmationText, ConfirmedAuthorization, OperationIntent,
};
use gwt_core::pm_change::ChangeRow;
use gwt_github::{client::ApiError, SpecOpsError};
use serde::Serialize;
use serde_json::{json, Value};

/// What a card can hold in full (decision-queue).
const MAX_LIST_BYTES: usize = 15 * 1024;

/// One thing a run deletes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct Doomed {
    /// The worktree that goes with the branch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<PathBuf>,
    pub branch: String,
    /// The commit in the folder: other work under the same name is not what
    /// the user approved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
}

impl Doomed {
    /// A card masks what looks like a secret. Nobody can approve a name they
    /// do not see.
    fn shows_in_full(&self) -> bool {
        let shown = gwt_core::pm_change::shows_in_full;
        shown(&self.branch)
            && self
                .folder
                .as_ref()
                .is_none_or(|folder| shown(&folder.display().to_string()))
    }
}

pub(super) struct Request<'a> {
    pub operation: &'static str,
    /// The params without `reason` and `dry_run`, resolved, so that the same
    /// call finds its own card.
    pub params: Value,
    pub reason: Option<&'a str>,
    pub doomed: &'a [Doomed],
    /// What the run does, in a sentence or two.
    pub effect: String,
}

pub(super) enum Approval {
    /// Delete exactly the list, then [`finish`].
    Granted(Box<Attempt>),
    /// Nothing may be deleted; the caller answers with this beside its report.
    Withheld(Value),
}

/// Whether an agent calls. A person at their own terminal needs no card.
pub(super) fn needed() -> bool {
    super::pm::ambient_session_id().is_some() || started_by_a_session()
}

/// An agent may start gwtd without its own environment. The processes above
/// this one still show the session.
#[cfg(not(test))]
fn started_by_a_session() -> bool {
    crate::process::runs_with_variable_above(std::process::id(), gwt_agent::GWT_SESSION_ID_ENV)
}

/// Whoever runs the tests may be such an agent.
#[cfg(test)]
fn started_by_a_session() -> bool {
    false
}

/// Whether the caller may delete the list now. Raises the card when it may not.
pub(super) fn ask(repo_path: &Path, request: &Request<'_>) -> Result<Approval, SpecOpsError> {
    let repo_path = gwt_core::paths::resolve_current_worktree_root(repo_path);
    let session = super::pm::ambient_session_id()
        .filter(|session| super::pm::session_is_registered_pm(&repo_path, session))
        .ok_or_else(|| {
            SpecOpsError::from(ApiError::PermissionDenied {
                message: format!(
                    "{} deletes only for the project's registered PM; report the need to the PM on the Board",
                    request.operation
                ),
            })
        })?;
    let reason = crate::host_operations::required_reason(request.reason).map_err(refused)?;
    if let Some(one) = request.doomed.iter().find(|one| !one.shows_in_full()) {
        return Err(refused(format!(
            "the card cannot show `{}` in full, because its name looks like a secret; name the others with `branches` and leave this one to the user",
            one.branch
        )));
    }
    let list = List::of(request.doomed);
    let materials = format!("{}\n\n{}\n\nWhy: {reason}", request.effect, list.text());
    let rows = serde_json::to_vec(&list.rows()).map_err(super::serde_as_api_error)?;
    if materials.len().max(rows.len()) > MAX_LIST_BYTES {
        return Err(refused(format!(
            "{} deletions do not fit on one card; name fewer with `branches`",
            request.doomed.len()
        )));
    }
    let doomed = json!(request.doomed);
    let outcome = authority::authorize_confirmed(
        &repo_path,
        &OperationIntent {
            operation: request.operation.into(),
            params: request.params.clone(),
        },
        &session,
        doomed.clone(),
        Some(&doomed),
        || ConfirmationText {
            materials,
            note:
                "gwt deletes only what this card names, only after you approve it, and only once."
                    .into(),
            effect: request.effect.clone(),
            reason: Some(reason.clone()),
            about: list.rows(),
        },
    )
    .map_err(super::io_as_api_error)?;
    let (status, decision_id, message) = match outcome {
        ConfirmedAuthorization::Granted(attempt) => return Ok(Approval::Granted(attempt)),
        ConfirmedAuthorization::Waiting(id) => (
            "confirmation_required",
            id,
            "Nothing was deleted. The user has a Decide card that names every candidate; continue other work, and call the operation again with the same params after they approve it.",
        ),
        ConfirmedAuthorization::Declined(id) => (
            "declined",
            id,
            "Nothing was deleted. The user did not approve this list; do not ask for it again. They can still clean up on the screen themselves.",
        ),
    };
    Ok(Approval::Withheld(json!({
        "status": status,
        "decision_id": decision_id,
        "message": message,
    })))
}

/// Audit what an approved run did, and answer with its report. `run` says
/// whether everything on the card is gone. What was deleted is never lost: a
/// run that failed is audited too, and an audit that failed is only added to
/// the report.
pub(super) fn finish(
    repo_path: &Path,
    attempt: &Attempt,
    run: Result<(bool, Value), SpecOpsError>,
) -> Result<Value, SpecOpsError> {
    let repo_path = gwt_core::paths::resolve_current_worktree_root(repo_path);
    let (succeeded, after) = match &run {
        Ok((gone, report)) => (*gone, report.clone()),
        Err(error) => (false, json!({ "error": error.to_string() })),
    };
    let audited = attempt.finish(&repo_path, succeeded, after);
    let (_, mut report) = run?;
    if let Err(error) = audited {
        report["audit_error"] = error.to_string().into();
    }
    Ok(report)
}

fn refused(message: String) -> SpecOpsError {
    ApiError::Unexpected(message).into()
}

/// The list as a person reads it: the folder they share is said once.
struct List<'a> {
    parent: Option<&'a Path>,
    names: Vec<ChangeRow>,
}

impl<'a> List<'a> {
    fn of(doomed: &'a [Doomed]) -> Self {
        let parent = doomed
            .first()
            .and_then(|first| first.folder.as_deref()?.parent())
            .filter(|parent| {
                doomed
                    .iter()
                    .all(|one| one.folder.as_deref().and_then(Path::parent) == Some(*parent))
            });
        let names = doomed
            .iter()
            .map(|one| {
                let Some(folder) = &one.folder else {
                    return ChangeRow::about("Branch", &one.branch);
                };
                let shown = parent
                    .and_then(|parent| folder.strip_prefix(parent).ok())
                    .unwrap_or(folder);
                let mut row = ChangeRow::about("Folder", &shown.display().to_string());
                let branch = ChangeRow::about("Branch", &one.branch).after;
                row.after.push_str(&format!(", branch {branch}"));
                row
            })
            .collect();
        Self { parent, names }
    }

    fn rows(&self) -> Vec<ChangeRow> {
        self.names
            .iter()
            .cloned()
            .chain(
                self.parent.map(|parent| {
                    ChangeRow::about("Folders are in", &parent.display().to_string())
                }),
            )
            .collect()
    }

    fn text(&self) -> String {
        self.rows()
            .iter()
            .map(|row| format!("- {}: {}", row.label, row.after))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::worktree_gc::{self, WorktreeCommand};
    use crate::pm_registry::{self, PmPrefs, PmRegistration};
    use gwt_core::decision_queue::{self as queue, AnsweredBy};
    use gwt_core::test_support::{EnvLockGuard, ScopedEnvOverride, ScopedGwtHome};

    fn git(cwd: &Path, args: &[&str]) -> String {
        let output = gwt_core::process::hidden_command("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .expect("git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    struct Project {
        _home: ScopedGwtHome,
        _env: EnvLockGuard,
        temp: tempfile::TempDir,
        repo: PathBuf,
    }

    impl Project {
        fn new() -> Self {
            let env = crate::env_test_lock()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let temp = tempfile::tempdir().expect("tempdir");
            let home = ScopedGwtHome::set(temp.path().join("home"));
            let repo = temp.path().join("repo");
            std::fs::create_dir_all(&repo).expect("repo");
            for args in [
                &["init", "-q", "-b", "develop"][..],
                &["config", "maintenance.auto", "false"],
                &["config", "gc.auto", "0"],
                &["config", "user.email", "t@example.com"],
                &["config", "user.name", "t"],
                &["commit", "-q", "--allow-empty", "-m", "init"],
                &["update-ref", "refs/remotes/origin/develop", "HEAD"],
            ] {
                git(&repo, args);
            }
            pm_registry::save_pm_prefs(
                &pm_registry::pm_prefs_path_for_repo_path(&repo),
                &PmPrefs {
                    registration: Some(PmRegistration {
                        session_id: "pm-1".into(),
                        agent_id: "codex".into(),
                        worktree_path: repo.display().to_string(),
                        created_at: None,
                        consecutive_crashes: 0,
                        next_not_before: None,
                    }),
                    ..PmPrefs::default()
                },
            )
            .expect("PM");
            Self {
                _home: home,
                _env: env,
                temp,
                repo,
            }
        }

        fn add(&self, name: &str) -> PathBuf {
            let path = self.temp.path().join("work").join(name);
            git(
                &self.repo,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    &format!("work/{name}"),
                    path.to_str().expect("utf8"),
                ],
            );
            path
        }

        fn call(
            &self,
            session: Option<&str>,
            branches: &[&str],
            dry_run: bool,
            reason: Option<&str>,
        ) -> Result<Value, String> {
            let _session = match session {
                Some(session) => ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, session),
                None => ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV),
            };
            let mut out = String::new();
            worktree_gc::run(
                &mut crate::cli::TestEnv::new(self.repo.clone()),
                WorktreeCommand::RemoveMerged {
                    dry_run,
                    base: None,
                    branches: branches.iter().map(|name| (*name).to_string()).collect(),
                    reason: reason.map(str::to_owned),
                },
                &mut out,
            )
            .map_err(|error| error.to_string())?;
            Ok(serde_json::from_str(&out).expect("json"))
        }

        /// The PM's own call for everything.
        fn pm(&self) -> Value {
            self.call(Some("pm-1"), &[], false, Some("Their tasks are done"))
                .expect("PM call")
        }

        fn open_cards(&self) -> Vec<queue::DecisionItem> {
            queue::list(&self.repo, None, false).expect("queue")
        }

        fn answer(&self, id: &str, option: &str, by: AnsweredBy) {
            queue::answer(&self.repo, id, option, by).expect("answer");
        }
    }

    fn waiting(report: &Value) -> String {
        assert_eq!(
            report["approval"]["status"], "confirmation_required",
            "{report}"
        );
        assert_eq!(report["dry_run"], true, "{report}");
        assert_eq!(report["removed"], json!([]), "{report}");
        report["approval"]["decision_id"]
            .as_str()
            .expect("card")
            .to_string()
    }

    fn removed(report: &Value) -> Vec<&str> {
        report["removed"]
            .as_array()
            .expect("removed")
            .iter()
            .map(|entry| entry["branch"].as_str().expect("branch"))
            .collect()
    }

    /// FR-025: one card names every folder and branch; nothing goes before the
    /// user approves it, and an approval deletes once.
    #[test]
    fn a_pm_deletes_only_what_the_user_approved_on_one_card() {
        let project = Project::new();
        let folders: Vec<_> = (1..=25)
            .map(|n| project.add(&format!("issue-{n}")))
            .collect();

        // Looking needs no card, and a deletion needs a reason.
        let dry = project
            .call(Some("pm-1"), &[], true, None)
            .expect("dry run");
        assert_eq!(dry["candidates"].as_array().map(Vec::len), Some(25));
        assert!(dry.get("approval").is_none());
        let error = project.call(Some("pm-1"), &[], false, None).unwrap_err();
        assert!(error.contains("reason is required"), "{error}");
        assert!(project.open_cards().is_empty());

        let id = waiting(&project.pm());
        assert_eq!(waiting(&project.pm()), id, "one card for one clean-up");
        let cards = project.open_cards();
        assert_eq!(cards.len(), 1);
        let shown = cards[0].changed.as_ref().expect("card");
        assert_eq!(shown.changes.len(), 1);
        let rows = &shown.changes[0].rows;
        for n in 1..=25 {
            let row = format!("\"issue-{n}\", branch \"work/issue-{n}\"");
            assert!(rows.iter().any(|shown| shown.after == row), "{row}");
            assert!(cards[0].materials.contains(&row), "{row}");
        }
        assert_eq!(
            shown.changes[0].reason.as_deref(),
            Some("Their tasks are done")
        );
        assert!(folders.iter().all(|folder| folder.is_dir()));

        project.answer(&id, queue::APPROVE_OPERATION, AnsweredBy::User);
        let done = project.pm();
        assert!(done.get("approval").is_none(), "{done}");
        assert_eq!(removed(&done).len(), 25);
        assert!(folders.iter().all(|folder| !folder.exists()));
        assert_eq!(git(&project.repo, &["branch", "--list", "work/*"]), "");

        // The approval is spent: a folder of the same name asks again.
        let again = project.add("issue-1");
        waiting(&project.pm());
        assert!(again.is_dir());
    }

    /// FR-025: a list that changed after the approval is asked for again.
    #[test]
    fn a_list_that_changed_after_the_approval_is_asked_for_again() {
        let project = Project::new();
        let one = project.add("issue-1");
        let two = project.add("issue-2");

        // Unsaved work appears.
        let id = waiting(&project.pm());
        project.answer(&id, queue::APPROVE_OPERATION, AnsweredBy::User);
        std::fs::write(two.join("notes.txt"), "unsaved").expect("write");
        let id = waiting(&project.pm());
        assert!(one.is_dir() && two.is_dir());
        let card = project.open_cards().remove(0);
        let shown = card.changed.expect("card");
        let effect = shown.effect.expect("effect");
        assert!(effect.contains("the list changed"), "{effect}");
        assert!(!shown.changes[0]
            .rows
            .iter()
            .any(|row| row.after.contains("issue-2")));

        // The list grows.
        project.answer(&id, queue::APPROVE_OPERATION, AnsweredBy::User);
        let three = project.add("issue-3");
        let id = waiting(&project.pm());
        assert!(one.is_dir() && three.is_dir());

        // It grows while the card waits: the answer covers the older list.
        project.add("issue-4");
        assert_eq!(waiting(&project.pm()), id);
        project.answer(&id, queue::APPROVE_OPERATION, AnsweredBy::User);
        waiting(&project.pm());
        assert!(one.is_dir());

        // Naming the branches keeps new ones out of it.
        let named = || {
            project
                .call(
                    Some("pm-1"),
                    &["work/issue-3", "work/issue-1"],
                    false,
                    Some("Their tasks are done"),
                )
                .expect("PM call")
        };
        let id = waiting(&named());
        project.answer(&id, queue::APPROVE_OPERATION, AnsweredBy::User);
        project.add("issue-5");
        assert_eq!(removed(&named()), ["work/issue-1", "work/issue-3"]);
        assert!(two.join("notes.txt").is_file());
    }

    /// FR-025: a "no" is for the list the user saw. That list is not asked for
    /// again; another one is.
    #[test]
    fn a_declined_list_does_not_answer_for_another_one() {
        let project = Project::new();
        let one = project.add("issue-1");
        let id = waiting(&project.pm());
        project.answer(&id, queue::DECLINE_OPERATION, AnsweredBy::User);
        assert_eq!(project.pm()["approval"]["status"], "declined");
        assert!(project.open_cards().is_empty());

        let two = project.add("issue-2");
        let next = waiting(&project.pm());
        assert_ne!(next, id);
        let card = project.open_cards().remove(0);
        let effect = card.changed.expect("card").effect.expect("effect");
        assert!(!effect.contains("You approved"), "{effect}");
        project.answer(&next, queue::APPROVE_OPERATION, AnsweredBy::User);
        assert_eq!(removed(&project.pm()), ["work/issue-1", "work/issue-2"]);
        assert!(!one.exists() && !two.exists());
    }

    /// FR-025: other work under an approved name is not what was approved.
    #[test]
    fn a_folder_with_other_work_of_the_same_name_is_asked_for_again() {
        let project = Project::new();
        let one = project.add("issue-1");
        let id = waiting(&project.pm());
        project.answer(&id, queue::APPROVE_OPERATION, AnsweredBy::User);
        git(&one, &["commit", "-q", "--allow-empty", "-m", "new work"]);
        git(
            &project.repo,
            &["update-ref", "refs/remotes/origin/develop", "work/issue-1"],
        );
        assert_ne!(waiting(&project.pm()), id);
        assert!(one.is_dir());
    }

    /// FR-025: an approved run that left something is not reported as done.
    #[test]
    fn an_approved_run_that_left_something_is_reported_as_failed() {
        use crate::worktree::removal::after_judging;
        let project = Project::new();
        let one = project.add("issue-1");
        let id = waiting(&project.pm());
        project.answer(&id, queue::APPROVE_OPERATION, AnsweredBy::User);
        let late = one.clone();
        after_judging::once(move || {
            git(&late, &["commit", "-q", "--allow-empty", "-m", "late"]);
        });
        let report = project.pm();
        assert_eq!(report["removed"], json!([]), "{report}");
        assert!(one.is_dir());
        let audit = std::fs::read_to_string(authority::audit_path(&project.repo)).expect("audit");
        let last = audit.lines().last().expect("outcome");
        assert!(last.contains("\"event\":\"failed\""), "{last}");
    }

    /// FR-025: a run that broke off after the approval is audited, and a list
    /// that was deleted is answered even when the audit cannot be written.
    #[test]
    fn what_happened_after_the_approval_is_never_lost() {
        let project = Project::new();
        let doomed = [Doomed {
            folder: None,
            branch: "work/issue-1".into(),
            head: None,
        }];
        let attempt = || {
            let _pm = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "pm-1");
            let ask = || {
                ask(
                    &project.repo,
                    &Request {
                        operation: "branch.prune_merged",
                        params: json!({}),
                        reason: Some("Done"),
                        doomed: &doomed,
                        effect: "gwt deletes 1 branch.".into(),
                    },
                )
                .expect("ask")
            };
            let Approval::Withheld(answer) = ask() else {
                panic!("a card first");
            };
            let id = answer["decision_id"].as_str().expect("card");
            project.answer(id, queue::APPROVE_OPERATION, AnsweredBy::User);
            let Approval::Granted(attempt) = ask() else {
                panic!("approved");
            };
            attempt
        };
        let audit = authority::audit_path(&project.repo);
        let error = finish(&project.repo, &attempt(), Err(refused("git broke".into())))
            .expect_err("the error stays an error");
        assert!(error.to_string().contains("git broke"), "{error}");
        let text = std::fs::read_to_string(&audit).expect("audit");
        let last = text.lines().last().expect("outcome");
        assert!(last.contains("\"event\":\"failed\"") && last.contains("git broke"));

        let granted = attempt();
        std::fs::remove_file(&audit).expect("audit away");
        std::fs::create_dir(&audit).expect("audit blocked");
        let report = finish(
            &project.repo,
            &granted,
            Ok((true, json!({"removed": ["work/issue-1"]}))),
        )
        .expect("what was deleted is answered");
        assert_eq!(report["removed"], json!(["work/issue-1"]));
        assert!(report["audit_error"].is_string(), "{report}");
    }

    /// FR-025: a name the card would mask cannot be approved.
    #[test]
    fn a_name_the_card_cannot_show_is_refused() {
        let project = Project::new();
        let hidden = project.add("sk-learn-pipeline-fix-for-all");
        project.add("issue-1");
        let error = project
            .call(Some("pm-1"), &[], false, Some("Done"))
            .unwrap_err();
        assert!(error.contains("cannot show"), "{error}");
        assert!(project.open_cards().is_empty());
        let named = project
            .call(Some("pm-1"), &["work/issue-1"], false, Some("Done"))
            .expect("the others");
        waiting(&named);
        assert!(hidden.is_dir());
    }

    /// FR-025: only the user's own approval counts, and only the PM may ask.
    #[test]
    fn nobody_else_can_let_a_deletion_run() {
        let project = Project::new();
        let folder = project.add("issue-1");

        let id = waiting(&project.pm());
        project.answer(&id, queue::APPROVE_OPERATION, AnsweredBy::Pm);
        assert_eq!(project.pm()["approval"]["status"], "declined");
        assert!(folder.is_dir());

        let error = project
            .call(Some("worker-1"), &[], false, Some("Done"))
            .unwrap_err();
        assert!(error.contains("registered PM"), "{error}");
        assert!(folder.is_dir());

        // The person's own terminal works as before.
        let done = project.call(None, &[], false, None).expect("person");
        assert_eq!(removed(&done), ["work/issue-1"]);
    }

    /// Nothing to delete is an answer, not a question.
    #[test]
    fn an_empty_list_needs_no_card() {
        let project = Project::new();
        let folder = project.add("issue-1");
        std::fs::write(folder.join("notes.txt"), "unsaved").expect("write");
        let report = project.pm();
        assert!(report.get("approval").is_none(), "{report}");
        assert_eq!(report["kept"].as_array().map(Vec::len), Some(2), "{report}");
        assert!(project.open_cards().is_empty());
    }
}
