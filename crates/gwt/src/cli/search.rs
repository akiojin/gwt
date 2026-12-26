//! `search` JSON operation family module (SPEC-1942 US-15, FR-106..FR-108).
//!
//! Thin CLI wrapper over [`crate::index_search::search_project_index`] so the
//! semantic search that skills document is a first-class JSON operation instead
//! of a Python-runner-only exception. LLM agents provide scopes through
//! `params.scopes`; the legacy argv parser remains for internal command-model
//! tests. Scope flags mirror
//! [`IndexSearchScope`]; passing no scope flag uses the same default scope
//! merge as the GUI search window.

use gwt_github::{client::ApiError, SpecOpsError};

use crate::protocol::{IndexSearchMatchMode, IndexSearchResult, IndexSearchScope};

use super::{CliEnv, CliParseError};

/// Parsed `search` operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchCommand {
    pub query: String,
    /// Empty means "GUI default scope merge" (see
    /// `crate::index_search::search_project_index`).
    pub scopes: Vec<IndexSearchScope>,
    pub match_mode: IndexSearchMatchMode,
    pub n_results: Option<usize>,
    pub json: bool,
}

/// Parse a legacy search argv slice into a [`super::CliCommand`]
/// (SPEC-1942 US-15). Lives here instead of `cli.rs` to respect the SC-025
/// family-split size budget, mirroring `register::parse_args`.
pub fn parse_args(args: &[String]) -> Result<super::CliCommand, CliParseError> {
    parse(args).map(super::CliCommand::Search)
}

/// Parse the argv tail after the `search` verb. The query is the single
/// positional argument and may appear before, between, or after flags so the
/// legacy flag-first shape `search --issues "<query>"` parses.
pub fn parse(args: &[String]) -> Result<SearchCommand, CliParseError> {
    let mut query: Option<String> = None;
    let mut scopes: Vec<IndexSearchScope> = Vec::new();
    let mut match_mode = IndexSearchMatchMode::Semantic;
    let mut n_results: Option<usize> = None;
    let mut json = false;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--specs" => push_scope(&mut scopes, IndexSearchScope::Specs),
            "--issues" => push_scope(&mut scopes, IndexSearchScope::Issues),
            "--files" => push_scope(&mut scopes, IndexSearchScope::Files),
            "--files-docs" => push_scope(&mut scopes, IndexSearchScope::FilesDocs),
            "--memory" => push_scope(&mut scopes, IndexSearchScope::Memory),
            "--board" => push_scope(&mut scopes, IndexSearchScope::Board),
            "--discussions" => push_scope(&mut scopes, IndexSearchScope::Discussions),
            "--works" => push_scope(&mut scopes, IndexSearchScope::Works),
            "--reports" => push_scope(&mut scopes, IndexSearchScope::Reports),
            "--json" => json = true,
            "--match-mode" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or(CliParseError::MissingFlag("--match-mode"))?;
                match_mode = match value.as_str() {
                    "semantic" => IndexSearchMatchMode::Semantic,
                    "all_terms" => IndexSearchMatchMode::AllTerms,
                    _ => {
                        return Err(CliParseError::InvalidValue {
                            flag: "--match-mode",
                            reason: "expected semantic or all_terms",
                        })
                    }
                };
            }
            "--n-results" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or(CliParseError::MissingFlag("--n-results"))?;
                n_results = Some(
                    value
                        .parse()
                        .map_err(|_| CliParseError::InvalidNumber(value.clone()))?,
                );
            }
            other if other.starts_with("--") => {
                return Err(CliParseError::UnknownSubcommand(other.to_string()))
            }
            _ => {
                if query.is_some() {
                    // A second positional argument means an unquoted query;
                    // fail loudly instead of searching a truncated phrase.
                    return Err(CliParseError::Usage);
                }
                query = Some(args[i].clone());
            }
        }
        i += 1;
    }

    let query = query.ok_or(CliParseError::Usage)?;
    if query.trim().is_empty() {
        return Err(CliParseError::Usage);
    }
    Ok(SearchCommand {
        query,
        scopes,
        match_mode,
        n_results,
        json,
    })
}

fn push_scope(scopes: &mut Vec<IndexSearchScope>, scope: IndexSearchScope) {
    if !scopes.contains(&scope) {
        scopes.push(scope);
    }
}

pub fn run<E: CliEnv>(
    env: &mut E,
    cmd: SearchCommand,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let outcome = match crate::index_search::search_project_index_attempt(
        env.repo_path(),
        &cmd.query,
        &cmd.scopes,
        None,
        cmd.match_mode,
        // No watcher exists on the CLI path: the search state machine joins
        // the coordinated repair and waits before failing (Phase 70 FR-388).
        true,
        crate::index_search::RepairHost::DetachedWorker,
    ) {
        Ok(outcome) => outcome,
        Err(crate::index_search::IndexSearchAttemptError::Public(
            error @ crate::index_search::IndexSearchError::NotReady(_),
        )) => {
            // FR-388: typed retryable failure, never a silent empty success.
            render_not_ready(out, cmd.json, &error);
            return Ok(error.exit_code());
        }
        Err(crate::index_search::IndexSearchAttemptError::Public(
            error @ crate::index_search::IndexSearchError::SearchFailed(_),
        )) => {
            // Phase 70a FR-400: a query-contract failure against a healthy
            // scope is non-retryable and must never enter the repair wait.
            render_search_failed(out, cmd.json, &error);
            return Ok(error.exit_code());
        }
        Err(error @ crate::index_search::IndexSearchAttemptError::Unavailable(_)) => {
            render_search_unavailable(out, cmd.json, &error);
            return Ok(error.exit_code());
        }
        Err(error @ crate::index_search::IndexSearchAttemptError::RepairRequired(_)) => {
            // Issue #3866 AC-3: a stop state only `index.repair` clears is
            // non-retryable and carries its recovery step.
            render_repair_required(out, cmd.json, &error);
            return Ok(error.exit_code());
        }
        Err(error @ crate::index_search::IndexSearchAttemptError::PythonRequired(_)) => {
            render_python_required(out, cmd.json, &error);
            return Ok(error.exit_code());
        }
        Err(crate::index_search::IndexSearchAttemptError::Public(error)) => {
            return Err(SpecOpsError::from(ApiError::Unexpected(error.to_string())));
        }
    };
    let mut results = outcome.results;
    let mut suggestions = outcome.suggestions;
    if let Some(limit) = cmd.n_results {
        results.truncate(limit);
        suggestions.truncate(limit);
    }
    drop_excerpts(&mut results);
    drop_excerpts(&mut suggestions);
    if cmd.json {
        render_json(
            out,
            &cmd.query,
            &results,
            &suggestions,
            &outcome.stale_scopes,
            outcome.refresh_queued,
            &outcome.unavailable_scopes,
        );
    } else {
        render_text(out, &results, &suggestions);
        if !outcome.stale_scopes.is_empty() {
            out.push_str(&format!(
                "note: stale scopes [{}] served from the last verified index; refresh queued\n",
                outcome.stale_scopes.join(", ")
            ));
        }
        render_unavailable_scope_warning(out, &outcome.unavailable_scopes);
    }
    Ok(0)
}

/// The excerpt is for the search window. Agents read this output in full, so
/// it keeps its size.
fn drop_excerpts(results: &mut [IndexSearchResult]) {
    for result in results {
        result.excerpt = None;
    }
}

fn render_search_unavailable(
    out: &mut String,
    json: bool,
    error: &crate::index_search::IndexSearchAttemptError,
) {
    let crate::index_search::IndexSearchAttemptError::Unavailable(unavailable) = error else {
        return;
    };
    if json {
        let payload = serde_json::json!({
            "ok": false,
            "error_code": "SEARCH_UNAVAILABLE",
            "retryable": true,
            "reason": unavailable.reason,
            "retry_after_ms": unavailable.retry_after_ms,
            "holder": unavailable.holder,
            "start_decision": crate::index_search::SEARCH_UNAVAILABLE_START_DECISION,
            "recovery": unavailable.recovery(),
        });
        out.push_str(&payload.to_string());
        out.push('\n');
    } else {
        out.push_str(&format!("{error}\n"));
    }
}

fn render_repair_required(
    out: &mut String,
    json: bool,
    error: &crate::index_search::IndexSearchAttemptError,
) {
    let crate::index_search::IndexSearchAttemptError::RepairRequired(required) = error else {
        return;
    };
    if json {
        let payload = serde_json::json!({
            "ok": false,
            "error_code": "INDEX_REPAIR_REQUIRED",
            "retryable": false,
            "reason": required.reason,
            "affected_scopes": required.affected_scopes,
            "recovery": required.recovery,
        });
        out.push_str(&payload.to_string());
        out.push('\n');
    } else {
        out.push_str(&format!("{error}\n"));
    }
}

/// Only the person can install it, so an agent is told to pass it on and to
/// look for duplicates another way meanwhile.
fn render_python_required(
    out: &mut String,
    json: bool,
    error: &crate::index_search::IndexSearchAttemptError,
) {
    let recovery = crate::index_search::PYTHON_REQUIRED_RECOVERY;
    if json {
        let payload = serde_json::json!({
            "ok": false,
            "error_code": error.error_code(),
            "retryable": false,
            "reason": error.to_string(),
            "recovery": recovery,
        });
        out.push_str(&payload.to_string());
        out.push('\n');
    } else {
        out.push_str(&format!("{error}\n{recovery}\n"));
    }
}

fn render_not_ready(out: &mut String, json: bool, error: &crate::index_search::IndexSearchError) {
    let crate::index_search::IndexSearchError::NotReady(not_ready) = error else {
        return;
    };
    if json {
        let payload = serde_json::json!({
            "ok": false,
            "error_code": "INDEX_NOT_READY",
            "retryable": true,
            "reason": not_ready.reason,
            "affected_scopes": not_ready.affected_scopes,
            "waited_ms": not_ready.waited_ms,
            "retry_after_ms": not_ready.retry_after_ms,
            // Issue #4455 AC-3: a preflight caller must be able to tell a
            // running rebuild apart from an index nobody is repairing.
            "rebuild_in_progress": not_ready.rebuild_in_progress,
            "rebuilding_scopes": not_ready.rebuilding_scopes,
        });
        out.push_str(&payload.to_string());
        out.push('\n');
    } else {
        out.push_str(&format!("index not ready: {error}\n"));
    }
}

fn render_search_failed(
    out: &mut String,
    json: bool,
    error: &crate::index_search::IndexSearchError,
) {
    let crate::index_search::IndexSearchError::SearchFailed(failed) = error else {
        return;
    };
    if json {
        let payload = serde_json::json!({
            "ok": false,
            "error_code": "SEARCH_FAILED",
            "retryable": false,
            "reason": failed.reason,
            "affected_scopes": failed.affected_scopes,
        });
        out.push_str(&payload.to_string());
        out.push('\n');
    } else {
        out.push_str(&format!("search failed: {error}\n"));
    }
}

fn render_json(
    out: &mut String,
    query: &str,
    results: &[IndexSearchResult],
    suggestions: &[IndexSearchResult],
    stale_scopes: &[String],
    refresh_queued: bool,
    unavailable_scopes: &[crate::index_search::IndexSearchUnavailableScope],
) {
    let mut payload = serde_json::json!({
        "ok": true,
        "query": query,
        "results": results,
        "suggestions": suggestions,
    });
    // Additive freshness metadata (FR-387/FR-398): older clients that do not
    // understand these fields keep processing the legacy success payload.
    if !stale_scopes.is_empty() {
        payload["stale_scopes"] = serde_json::json!(stale_scopes);
        payload["refresh_queued"] = serde_json::json!(refresh_queued);
    }
    if !unavailable_scopes.is_empty() {
        payload["partial"] = serde_json::json!(true);
        payload["unavailable_scopes"] = serde_json::json!(unavailable_scopes);
    }
    out.push_str(&payload.to_string());
    out.push('\n');
}

fn render_unavailable_scope_warning(
    out: &mut String,
    unavailable_scopes: &[crate::index_search::IndexSearchUnavailableScope],
) {
    if unavailable_scopes.is_empty() {
        return;
    }
    let excluded = unavailable_scopes
        .iter()
        .map(|scope| format!("{} ({})", scope.scope, scope.reason))
        .collect::<Vec<_>>()
        .join(", ");
    out.push_str(&format!(
        "warning: partial search; unavailable scopes excluded: {excluded}; check index.status for recovery\n"
    ));
}

fn render_text(out: &mut String, results: &[IndexSearchResult], suggestions: &[IndexSearchResult]) {
    if results.is_empty() && suggestions.is_empty() {
        out.push_str("no results\n");
        return;
    }
    for result in results {
        out.push_str(&format_result_line(result));
    }
    if !suggestions.is_empty() {
        out.push_str(&format!(
            "suggestions ({} semantic, not strict matches):\n",
            suggestions.len()
        ));
        for suggestion in suggestions {
            out.push_str(&format_result_line(suggestion));
        }
    }
}

fn format_result_line(result: &IndexSearchResult) -> String {
    let distance = result
        .distance
        .map(|value| format!("{value:.4}"))
        .unwrap_or_else(|| "-".to_string());
    if result.subtitle.is_empty() {
        format!(
            "[{}] {} {}\n",
            result.scope.as_str(),
            distance,
            result.title
        )
    } else {
        format!(
            "[{}] {} {} — {}\n",
            result.scope.as_str(),
            distance,
            result.title,
            result.subtitle
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::IndexSearchTarget;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    fn sample_result(scope: IndexSearchScope, title: &str) -> IndexSearchResult {
        IndexSearchResult {
            scope,
            title: title.to_string(),
            subtitle: "subtitle".to_string(),
            preview: "preview".to_string(),
            distance: Some(0.1234),
            match_mode: None,
            matched_terms: Vec::new(),
            missing_terms: Vec::new(),
            excerpt: Some("around the match".to_string()),
            target: IndexSearchTarget::Issue { number: 3049 },
        }
    }

    #[test]
    fn parse_query_only_uses_default_scope_merge() {
        let cmd = parse(&s(&["workspace owner"])).expect("query only must parse");
        assert_eq!(cmd.query, "workspace owner");
        assert!(cmd.scopes.is_empty(), "no flag means default scope merge");
        assert_eq!(cmd.match_mode, IndexSearchMatchMode::Semantic);
        assert_eq!(cmd.n_results, None);
        assert!(!cmd.json);
    }

    #[test]
    fn parse_accepts_query_after_scope_flag() {
        // The exact misuse shape that motivated US-15:
        // Legacy flag-first shape `search --issues "<query>"` must parse.
        let cmd = parse(&s(&["--issues", "workspace owner resume"])).expect("flag-first parse");
        assert_eq!(cmd.query, "workspace owner resume");
        assert_eq!(cmd.scopes, vec![IndexSearchScope::Issues]);
    }

    #[test]
    fn parse_merges_and_dedupes_scope_flags() {
        let cmd = parse(&s(&["--issues", "--specs", "--issues", "q"])).expect("multi scope");
        assert_eq!(
            cmd.scopes,
            vec![IndexSearchScope::Issues, IndexSearchScope::Specs]
        );
    }

    #[test]
    fn parse_supports_every_scope_flag() {
        let cmd = parse(&s(&[
            "q",
            "--specs",
            "--issues",
            "--files",
            "--files-docs",
            "--memory",
            "--board",
            "--discussions",
        ]))
        .expect("all scopes");
        assert_eq!(
            cmd.scopes,
            vec![
                IndexSearchScope::Specs,
                IndexSearchScope::Issues,
                IndexSearchScope::Files,
                IndexSearchScope::FilesDocs,
                IndexSearchScope::Memory,
                IndexSearchScope::Board,
                IndexSearchScope::Discussions,
            ]
        );
    }

    #[test]
    fn parse_match_mode_all_terms() {
        let cmd = parse(&s(&["q", "--match-mode", "all_terms"])).expect("match mode");
        assert_eq!(cmd.match_mode, IndexSearchMatchMode::AllTerms);
    }

    #[test]
    fn parse_match_mode_rejects_unknown_value() {
        let err = parse(&s(&["q", "--match-mode", "fuzzy"])).unwrap_err();
        assert!(
            matches!(
                err,
                CliParseError::InvalidValue {
                    flag: "--match-mode",
                    ..
                }
            ),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn parse_n_results() {
        let cmd = parse(&s(&["q", "--n-results", "5"])).expect("n results");
        assert_eq!(cmd.n_results, Some(5));
    }

    #[test]
    fn parse_n_results_rejects_non_number() {
        let err = parse(&s(&["q", "--n-results", "many"])).unwrap_err();
        assert!(
            matches!(err, CliParseError::InvalidNumber(ref v) if v == "many"),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn parse_json_flag() {
        let cmd = parse(&s(&["--json", "q"])).expect("json flag");
        assert!(cmd.json);
    }

    #[test]
    fn parse_missing_query_is_usage() {
        assert!(matches!(parse(&s(&[])), Err(CliParseError::Usage)));
        assert!(matches!(
            parse(&s(&["--issues"])),
            Err(CliParseError::Usage)
        ));
        assert!(matches!(parse(&s(&["   "])), Err(CliParseError::Usage)));
    }

    #[test]
    fn parse_rejects_unknown_flag() {
        let err = parse(&s(&["--bogus", "q"])).unwrap_err();
        assert!(
            matches!(err, CliParseError::UnknownSubcommand(ref v) if v == "--bogus"),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn parse_rejects_second_positional_argument() {
        // Unquoted multi-word queries are a usage error, not silent truncation.
        assert!(matches!(
            parse(&s(&["foo", "bar"])),
            Err(CliParseError::Usage)
        ));
    }

    #[test]
    fn render_json_emits_machine_readable_payload() {
        let mut out = String::new();
        render_json(
            &mut out,
            "q",
            &[sample_result(IndexSearchScope::Issues, "issue hit")],
            &[sample_result(IndexSearchScope::Specs, "spec suggestion")],
            &[],
            false,
            &[],
        );
        let payload: serde_json::Value = serde_json::from_str(out.trim()).expect("valid JSON");
        assert_eq!(payload["ok"], serde_json::Value::Bool(true));
        assert_eq!(payload["query"], "q");
        assert_eq!(payload["results"][0]["scope"], "issues");
        assert_eq!(payload["results"][0]["title"], "issue hit");
        assert_eq!(payload["suggestions"][0]["scope"], "specs");
        // No stale metadata unless scopes were actually stale (FR-398
        // additive fields).
        assert!(payload.get("stale_scopes").is_none());
    }

    #[test]
    fn render_json_adds_freshness_metadata_for_stale_scopes() {
        let mut out = String::new();
        render_json(&mut out, "q", &[], &[], &["issues".to_string()], true, &[]);
        let payload: serde_json::Value = serde_json::from_str(out.trim()).expect("valid JSON");
        assert_eq!(payload["ok"], serde_json::Value::Bool(true));
        assert_eq!(payload["stale_scopes"][0], "issues");
        assert_eq!(payload["refresh_queued"], serde_json::Value::Bool(true));
    }

    #[test]
    fn partial_search_reports_every_unavailable_scope_in_json_and_text() {
        let unavailable = vec![
            crate::index_search::IndexSearchUnavailableScope {
                scope: "issues".into(),
                reason: "repair_stopped".into(),
            },
            crate::index_search::IndexSearchUnavailableScope {
                scope: "memory".into(),
                reason: "missing".into(),
            },
        ];
        let mut json_out = String::new();
        render_json(
            &mut json_out,
            "q",
            &[sample_result(IndexSearchScope::Specs, "usable hit")],
            &[],
            &[],
            false,
            &unavailable,
        );
        let payload: serde_json::Value = serde_json::from_str(json_out.trim()).unwrap();
        assert_eq!(payload["ok"], true);
        assert_eq!(payload["partial"], true);
        assert_eq!(payload["results"][0]["title"], "usable hit");
        assert_eq!(
            payload["unavailable_scopes"],
            serde_json::json!(unavailable)
        );

        let mut text_out = String::new();
        render_unavailable_scope_warning(&mut text_out, &unavailable);
        assert!(text_out.contains("warning: partial search"));
        assert!(text_out.contains("issues (repair_stopped)"));
        assert!(text_out.contains("memory (missing)"));
    }

    #[test]
    fn render_not_ready_json_reports_retryable_error_contract() {
        use crate::index_search::{IndexSearchError, IndexSearchNotReady};
        let mut out = String::new();
        let error = IndexSearchError::NotReady(IndexSearchNotReady {
            reason: "files index is missing".to_string(),
            affected_scopes: vec!["files".to_string()],
            waited_ms: 30_100,
            retry_after_ms: 5_000,
            rebuild_in_progress: true,
            rebuilding_scopes: vec!["files".to_string()],
        });
        render_not_ready(&mut out, true, &error);
        let payload: serde_json::Value = serde_json::from_str(out.trim()).expect("valid JSON");
        assert_eq!(payload["ok"], serde_json::Value::Bool(false));
        assert_eq!(payload["error_code"], "INDEX_NOT_READY");
        assert_eq!(payload["retryable"], serde_json::Value::Bool(true));
        assert_eq!(payload["affected_scopes"][0], "files");
        assert_eq!(payload["waited_ms"], 30_100);
        assert_eq!(payload["retry_after_ms"], 5_000);
        // Issue #4455 AC-3: a preflight caller must be able to tell a running
        // rebuild apart from an index nobody is repairing.
        assert_eq!(
            payload["rebuild_in_progress"],
            serde_json::Value::Bool(true)
        );
        assert_eq!(payload["rebuilding_scopes"][0], "files");
        assert_eq!(error.exit_code(), 75);
    }

    #[test]
    fn render_search_failed_json_reports_non_retryable_error_contract() {
        use crate::index_search::{IndexSearchError, IndexSearchFailed};
        let mut out = String::new();
        let error = IndexSearchError::SearchFailed(IndexSearchFailed {
            reason: "issues query failed: query embedding rejected".to_string(),
            affected_scopes: vec!["issues".to_string()],
        });

        render_search_failed(&mut out, true, &error);

        let payload: serde_json::Value = serde_json::from_str(out.trim()).expect("valid JSON");
        assert_eq!(payload["ok"], serde_json::Value::Bool(false));
        assert_eq!(payload["error_code"], "SEARCH_FAILED");
        assert_eq!(payload["retryable"], serde_json::Value::Bool(false));
        assert_eq!(payload["affected_scopes"][0], "issues");
        assert!(payload["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("query embedding rejected")));
        assert_eq!(error.exit_code(), 1);
    }

    #[test]
    fn render_search_unavailable_json_reports_retryable_error_contract() {
        use crate::index_search::{IndexSearchAttemptError, IndexSearchUnavailable};
        let mut out = String::new();
        let error = IndexSearchAttemptError::Unavailable(IndexSearchUnavailable {
            reason: "project index runner unavailable".to_string(),
            retry_after_ms: 5_000,
            holder: Some(Box::new(crate::index_resources::IndexRunnerHolder {
                repo_hash: "other-repo".into(),
                owner_pid: Some(42),
                project_root: Some(std::path::PathBuf::from("other-project")),
                action: Some("index-issues".into()),
                qos: Some("background".into()),
                model_state: Some("warming".into()),
                model_load_ms: Some(0),
            })),
        });

        render_search_unavailable(&mut out, true, &error);

        let payload: serde_json::Value = serde_json::from_str(out.trim()).expect("valid JSON");
        assert_eq!(payload["ok"], serde_json::Value::Bool(false));
        assert_eq!(payload["error_code"], "SEARCH_UNAVAILABLE");
        assert_eq!(payload["retryable"], serde_json::Value::Bool(true));
        assert_eq!(payload["retry_after_ms"], 5_000);
        assert_eq!(payload["holder"]["repo_hash"], "other-repo");
        assert_eq!(payload["holder"]["project_root"], "other-project");
        assert_eq!(payload["holder"]["action"], "index-issues");
        assert_eq!(payload["holder"]["qos"], "background");
        assert_eq!(payload["start_decision"], "known_approved_owner_only");
        let recovery = payload["recovery"]
            .as_str()
            .expect("start and retry guidance");
        assert!(recovery.contains("index.status"), "{recovery}");
        assert!(recovery.contains("approved implementation"), "{recovery}");
        assert!(recovery.contains("creating an Issue/SPEC"), "{recovery}");
        // Issue #4840 AC-c / AC-h: an index-independent preflight path and a
        // runner-specific action, distinct from lease contention guidance.
        assert!(recovery.contains("gh search issues"), "{recovery}");
        assert!(recovery.contains("index.repair"), "{recovery}");
        assert!(!recovery.contains("checkpoint"), "{recovery}");
        assert_eq!(error.error_code(), Some("SEARCH_UNAVAILABLE"));
        assert!(error.retryable());
        assert_eq!(error.retry_after_ms(), Some(5_000));
        assert_eq!(error.exit_code(), 1);
    }

    #[test]
    fn render_search_unavailable_lease_contention_gets_its_own_recovery() {
        use crate::index_search::{IndexSearchAttemptError, IndexSearchUnavailable};
        let mut out = String::new();
        let error = IndexSearchAttemptError::Unavailable(IndexSearchUnavailable {
            reason: "search heavy lease unavailable".to_string(),
            retry_after_ms: 5_000,
            holder: None,
        });

        render_search_unavailable(&mut out, true, &error);

        let payload: serde_json::Value = serde_json::from_str(out.trim()).expect("valid JSON");
        let recovery = payload["recovery"].as_str().expect("lease guidance");
        assert!(recovery.contains("checkpoint"), "{recovery}");
        assert!(recovery.contains("gh search issues"), "{recovery}");
        assert!(!recovery.contains("index.repair"), "{recovery}");
        assert!(error.to_string().contains(recovery), "{error}");
    }

    #[test]
    fn render_repair_required_json_reports_non_retryable_recovery_contract() {
        use crate::index_search::{IndexSearchAttemptError, IndexSearchRepairRequired};
        let error = IndexSearchAttemptError::RepairRequired(IndexSearchRepairRequired {
            reason: "issues index is cancelled".to_string(),
            affected_scopes: vec!["issues".to_string()],
            recovery: "run the index.repair JSON operation".to_string(),
        });

        let mut out = String::new();
        render_repair_required(&mut out, true, &error);
        let payload: serde_json::Value = serde_json::from_str(out.trim()).expect("valid JSON");
        assert_eq!(payload["ok"], serde_json::Value::Bool(false));
        assert_eq!(payload["error_code"], "INDEX_REPAIR_REQUIRED");
        assert_eq!(payload["retryable"], serde_json::Value::Bool(false));
        assert_eq!(payload["affected_scopes"][0], "issues");
        assert_eq!(payload["reason"], "issues index is cancelled");
        assert_eq!(payload["recovery"], "run the index.repair JSON operation");
        assert!(payload.get("retry_after_ms").is_none(), "{payload}");
        assert_eq!(error.exit_code(), 1);

        let mut text = String::new();
        render_repair_required(&mut text, false, &error);
        assert!(text.contains("index repair required"), "{text}");
        assert!(text.contains("index.repair"), "{text}");
    }

    /// setup-prerequisites-discoverability AC-007.
    #[test]
    fn a_missing_python_is_reported_as_the_persons_to_install() {
        let error = crate::index_search::IndexSearchAttemptError::PythonRequired(
            "Search needs Python 3.10 to 3.14.".into(),
        );
        let mut out = String::new();
        render_python_required(&mut out, true, &error);
        let payload: serde_json::Value = serde_json::from_str(out.trim()).expect("valid JSON");
        assert_eq!(payload["error_code"], "PYTHON_REQUIRED");
        assert_eq!(payload["retryable"], false);
        assert_eq!(payload["reason"], "Search needs Python 3.10 to 3.14.");
        let recovery = payload["recovery"].as_str().expect("what to do");
        assert!(recovery.contains("Do not install"), "{recovery}");
        assert!(recovery.contains("gh search issues"), "{recovery}");

        let mut text = String::new();
        render_python_required(&mut text, false, &error);
        assert!(
            text.starts_with("Search needs Python 3.10 to 3.14.\n"),
            "{text}"
        );
    }

    #[test]
    fn agent_output_carries_no_excerpt() {
        let mut results = vec![sample_result(IndexSearchScope::Issues, "issue hit")];
        assert!(results[0].excerpt.is_some());
        drop_excerpts(&mut results);
        let mut out = String::new();
        render_json(&mut out, "q", &results, &results, &[], false, &[]);
        assert!(
            out.contains("issue hit") && !out.contains("excerpt"),
            "{out}"
        );
    }

    #[test]
    fn render_text_lists_results_and_suggestions() {
        let mut out = String::new();
        render_text(
            &mut out,
            &[sample_result(IndexSearchScope::Issues, "issue hit")],
            &[sample_result(IndexSearchScope::Specs, "spec suggestion")],
        );
        assert!(out.contains("[issues]"), "scope tag missing: {out}");
        assert!(out.contains("issue hit"), "result title missing: {out}");
        assert!(
            out.contains("suggestions"),
            "suggestion header missing: {out}"
        );
        assert!(out.contains("spec suggestion"), "suggestion missing: {out}");
    }

    #[test]
    fn render_text_reports_empty_results() {
        let mut out = String::new();
        render_text(&mut out, &[], &[]);
        assert!(out.contains("no results"), "empty notice missing: {out}");
    }

    #[test]
    fn render_not_ready_text_mentions_the_retry_contract() {
        use crate::index_search::{IndexSearchError, IndexSearchNotReady};
        let mut out = String::new();
        let error = IndexSearchError::NotReady(IndexSearchNotReady {
            reason: "files index is missing".to_string(),
            affected_scopes: vec!["files".to_string()],
            waited_ms: 30_000,
            retry_after_ms: 5_000,
            rebuild_in_progress: false,
            rebuilding_scopes: Vec::new(),
        });
        render_not_ready(&mut out, false, &error);
        assert!(out.contains("index not ready"), "{out}");
        assert!(out.contains("files"), "{out}");
        // Non-NotReady errors render nothing (handled by the caller).
        let mut untouched = String::new();
        render_not_ready(
            &mut untouched,
            true,
            &IndexSearchError::Other("boom".to_string()),
        );
        assert!(untouched.is_empty());
    }

    /// Phase 70 (Issue #3264): the CLI search surface reports stale scopes
    /// additively and returns a typed retryable exit for missing scopes.
    #[cfg(unix)]
    #[test]
    fn run_reports_stale_metadata_and_not_ready_exit() {
        use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).expect("home");
        let _home = ScopedGwtHome::set(&home);

        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let git = |args: &[&str], cwd: &std::path::Path| {
            // The fixture home is not handed to a child, so keep host Git
            // configuration out of the fixture repository explicitly.
            let output = gwt_core::test_support::fixture_git_command(cwd)
                .args(args)
                .output()
                .expect("git");
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", repo.to_str().unwrap()], tmp.path());
        git(&["config", "user.email", "test@example.com"], &repo);
        git(&["config", "user.name", "Test User"], &repo);
        git(
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/example/project.git",
            ],
            &repo,
        );
        std::fs::write(repo.join("README.md"), "# repo\n").expect("readme");
        git(&["add", "README.md"], &repo);
        git(&["commit", "-m", "init"], &repo);

        let runner_log = tmp.path().join("runner-log.txt");
        let _log_env = ScopedEnvOverride::set("GWT_FAKE_RUNNER_LOG", &runner_log);
        let payload =
            r#"{"ok": true, "scopes": {"issues": {"state": "stale"}}, "stale_scopes": ["issues"]}"#;
        let _payload_env = ScopedEnvOverride::set("GWT_FAKE_RUNNER_PAYLOAD", payload);
        let python = gwt_core::runtime::project_index_python_path();
        std::fs::create_dir_all(python.parent().expect("venv dir")).expect("create venv dir");
        std::fs::write(
            &python,
            "#!/bin/sh\necho \"$@\" >> \"$GWT_FAKE_RUNNER_LOG\"\nprintf '%s\\n' \"$GWT_FAKE_RUNNER_PAYLOAD\"\n",
        )
        .expect("fake python");
        std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o755)).expect("chmod");

        let mut env = crate::cli::env::TestEnv::new(tmp.path().join("cache"));
        env.repo_path = repo.clone();

        // Text mode: verified results + stale note.
        let mut out = String::new();
        let command = SearchCommand {
            query: "stale lookup".to_string(),
            scopes: vec![IndexSearchScope::Issues],
            match_mode: IndexSearchMatchMode::Semantic,
            n_results: Some(5),
            json: false,
        };
        let code = run(&mut env, command.clone(), &mut out).expect("search runs");
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("stale scopes [issues]"), "{out}");

        // JSON mode carries the additive freshness metadata.
        let mut out = String::new();
        let mut json_command = command.clone();
        json_command.json = true;
        let code = run(&mut env, json_command, &mut out).expect("json search runs");
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("\"stale_scopes\""), "{out}");

        // Missing scopes return the typed retryable exit code (FR-388).
        let _wait = ScopedEnvOverride::set("GWT_INDEX_SEARCH_REPAIR_WAIT_MS", "100");
        let missing_payload = r#"{"ok": true, "scopes": {"issues": {"state": "missing"}}}"#;
        let _missing_env = ScopedEnvOverride::set("GWT_FAKE_RUNNER_PAYLOAD", missing_payload);
        let mut out = String::new();
        let mut not_ready = command.clone();
        not_ready.json = true;
        let code = run(&mut env, not_ready, &mut out).expect("not-ready returns typed exit");
        assert_eq!(code, 75, "{out}");
        assert!(out.contains("INDEX_NOT_READY"), "{out}");

        // The rebuild outlives this process, so it goes to a worker, once.
        let missing_payload = r#"{"ok": true, "scopes": {"board": {"state": "missing"}}}"#;
        let _missing_env = ScopedEnvOverride::set("GWT_FAKE_RUNNER_PAYLOAD", missing_payload);
        for _ in 0..2 {
            let mut out = String::new();
            let mut not_ready = command.clone();
            not_ready.scopes = vec![IndexSearchScope::Board];
            not_ready.json = true;
            assert_eq!(run(&mut env, not_ready, &mut out).expect("typed exit"), 75);
            assert!(out.contains("\"rebuilding_scopes\":[\"board\"]"), "{out}");
        }
        let handed_over: Vec<_> = crate::cli::index::DETACHED_OPERATIONS
            .with(|operations| operations.take())
            .into_iter()
            .filter(|(marker, _)| marker.ends_with("=board"))
            .collect();
        let [(marker, envelope)] = handed_over.as_slice() else {
            panic!("one worker for two searches: {handed_over:?}");
        };
        assert!(envelope.contains("index.rebuild"), "{envelope}");
        let ran = |action: &str| {
            std::fs::read_to_string(&runner_log)
                .unwrap_or_default()
                .lines()
                .any(|line| line.contains(action) && line.contains("--qos background"))
        };
        assert!(
            !ran("--action index-board"),
            "this process must not rebuild"
        );
        assert_eq!(marker, "GWT_INDEX_SEARCH_REPAIR=board");
        let _worker = ScopedEnvOverride::set("GWT_INDEX_SEARCH_REPAIR", "board");
        let mut out = String::new();
        let rebuild = crate::cli::index::IndexCommand::Rebuild {
            scope: crate::cli::index::IndexScope::Board,
        };
        let code = crate::cli::index::run(&mut env, rebuild, &mut out).expect("worker runs");
        assert_eq!(code, 0, "{out}");
        assert!(ran("--action index-board"), "the worker runs the rebuild");

        // The stale refresh queued in the background must actually run the
        // issues rebuild (single-flight against the fake runner) before the
        // scoped HOME reverts.
        while !std::fs::read_to_string(&runner_log)
            .unwrap_or_default()
            .contains("--action index-issues")
        {
            // test-hygiene: allow-short-duration Polling interval; the runner log decides.
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(
            crate::index_search::wait_for_index_search_repairs(std::time::Duration::from_secs(20)),
            "search-triggered repair did not settle before scoped HOME cleanup"
        );
    }
}
