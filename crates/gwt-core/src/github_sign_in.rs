//! What this machine last learned about the person's own GitHub sign-in
//! (github-api-budget FR-012). It comes only from answers GitHub gave to calls
//! gwt made anyway, and is kept beside the budget so that every gwt process
//! and page knows it. It holds no token and no account name.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::github_budget::BudgetLedger;
use crate::github_identity::TOKEN_VARIABLES;

/// Token scopes gwt needs on GitHub: the repositories themselves, and changes
/// to a project's checks.
pub const NEEDED_SCOPES: [&str; 2] = ["repo", "workflow"];

const FILE: &str = "sign-in.json";

/// What stands in the way until the person signs in again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "problem", rename_all = "snake_case")]
pub enum SignInProblem {
    /// GitHub no longer accepts the sign-in, or there is none.
    SignedOut,
    /// Signed in, without these of [`NEEDED_SCOPES`].
    PermissionMissing { missing: Vec<String> },
}

fn path(ledger: &BudgetLedger) -> PathBuf {
    ledger.dir().join(FILE)
}

/// The problem known now. Without a record, or with an unreadable one, there
/// is none: the next refusal tells again.
pub fn problem(ledger: &BudgetLedger) -> Option<SignInProblem> {
    serde_json::from_slice(&std::fs::read(path(ledger)).ok()?).ok()
}

/// Keep `now`, or forget the last problem with `None`.
pub fn record(ledger: &BudgetLedger, now: Option<SignInProblem>) {
    if problem(ledger) == now {
        return;
    }
    let _ = match &now {
        Some(problem) => crate::github_budget::write_json_atomic(&path(ledger), problem),
        None => std::fs::remove_file(path(ledger)),
    };
}

/// GitHub answered a call that used the person's sign-in.
pub fn accepted(ledger: &BudgetLedger) {
    // Another call working says nothing about a permission that is missing.
    if problem(ledger) == Some(SignInProblem::SignedOut) {
        record(ledger, None);
    }
}

/// GitHub or `gh` refused a call that used the person's sign-in with `words`.
pub fn refused(ledger: &BudgetLedger, words: &str) {
    if let Some(problem) = problem_in(words) {
        record(ledger, Some(problem));
    }
}

/// The problem that the words of a refusal name, if it is one of the sign-in.
fn problem_in(words: &str) -> Option<SignInProblem> {
    if crate::github_quota::is_rate_limit_stderr(words) {
        return None;
    }
    // Before the sign-in itself: `gh` says how to sign in there too.
    if words.contains("scope") {
        let missing: Vec<String> = NEEDED_SCOPES
            .into_iter()
            .filter(|scope| names_scope(words, scope))
            .map(str::to_owned)
            .collect();
        return (!missing.is_empty()).then_some(SignInProblem::PermissionMissing { missing });
    }
    [
        "gh auth login",
        "HTTP 401",
        "Bad credentials",
        "no oauth token",
    ]
    .iter()
    .any(|sign| words.contains(sign))
    .then_some(SignInProblem::SignedOut)
}

/// Whether `words` say that `scope` is missing, in one of the forms GitHub and
/// `gh` use: ``without `workflow` scope``, `needs the "workflow" scope`,
/// `missing required scopes [repo workflow]`.
fn names_scope(words: &str, scope: &str) -> bool {
    words.contains(&format!("without `{scope}` scope"))
        || words.contains(&format!("needs the \"{scope}\" scope"))
        || words
            .split_once("missing required scopes [")
            .and_then(|(_, rest)| rest.split_once(']'))
            .is_some_and(|(listed, _)| listed.split([' ', ',', '\'']).any(|listed| listed == scope))
}

/// Whether `token` belongs to the person and not to a GitHub App.
pub fn is_persons_token(token: &str) -> bool {
    !token.starts_with("ghs_")
}

/// A token in the environment goes before the sign-in, which then has nothing
/// to do with the answer.
pub fn environment_has_token() -> bool {
    TOKEN_VARIABLES
        .iter()
        .any(|name| crate::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signed_out() -> Option<SignInProblem> {
        Some(SignInProblem::SignedOut)
    }

    fn missing(scopes: &[&str]) -> Option<SignInProblem> {
        Some(SignInProblem::PermissionMissing {
            missing: scopes.iter().map(|scope| (*scope).to_owned()).collect(),
        })
    }

    #[test]
    fn a_refusal_of_the_sign_in_is_told_from_every_other_failure() {
        for (words, expected) in [
            ("To get started with GitHub CLI, please run:  gh auth login", signed_out()),
            ("HTTP 401: Bad credentials (https://api.github.com/graphql)\nTry authenticating with:  gh auth login", signed_out()),
            ("no oauth token found for github.com", signed_out()),
            ("GraphQL: refusing to allow an OAuth App to create or update workflow `.github/workflows/ci.yml` without `workflow` scope (mergePullRequest)", missing(&["workflow"])),
            ("This API operation needs the \"workflow\" scope. To request it, run:  gh auth refresh -h github.com -s workflow", missing(&["workflow"])),
            ("error: your authentication token is missing required scopes [repo workflow]\nTo request it, run:  gh auth refresh -s repo", missing(&["repo", "workflow"])),
            // A scope gwt never asks for is not the person's to add.
            ("error: your authentication token is missing required scopes [read:project]", None),
            ("HTTP 403: Resource not accessible by integration", None),
            ("HTTP 404: Not Found", None),
            ("error connecting to api.github.com", None),
            ("API rate limit exceeded for user. HTTP 403", None),
        ] {
            assert_eq!(problem_in(words), expected, "{words}");
        }
    }

    #[test]
    fn the_problem_stays_until_github_accepts_the_sign_in_again() {
        let home = tempfile::tempdir().unwrap();
        let ledger = BudgetLedger::at(home.path());
        accepted(&ledger);
        assert_eq!(problem(&ledger), None);
        refused(&ledger, "HTTP 401: Bad credentials");
        refused(&ledger, "HTTP 404: Not Found");
        assert_eq!(problem(&ledger), signed_out());
        accepted(&ledger);
        assert_eq!(problem(&ledger), None);

        refused(&ledger, "without `workflow` scope");
        accepted(&ledger);
        assert_eq!(
            problem(&ledger),
            missing(&["workflow"]),
            "reading still works"
        );
        record(&ledger, None);
        assert_eq!(problem(&ledger), None);
        assert!(!path(&ledger).exists());
    }

    #[test]
    fn an_apps_token_says_nothing_about_the_person() {
        assert!(is_persons_token("gho_x") && is_persons_token("github_pat_x"));
        assert!(!is_persons_token("ghs_x"));
    }
}
