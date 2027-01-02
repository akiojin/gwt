//! `gwtd hook block-bash-policy` — consolidated PreToolUse Bash policy hook.
//!
//! Evaluates the existing Bash safety rules in a fixed order and returns the
//! first blocking decision, if any.

use std::{io::Read, path::Path};

use super::{
    block_cd_command, block_file_ops, block_git_branch_ops, block_git_dir_override, block_git_push,
    effect_classifier,
    executed_commands::{
        command_name as normalize_command_name, executed_argvs, is_env_assignment,
    },
    HookError, HookEvent, HookOutput,
};

pub fn evaluate_bash_command(command: &str, worktree_root: &Path) -> Option<HookOutput> {
    effect_classifier::observe_bash_command(command, worktree_root, worktree_root);
    evaluate_bash_command_without_observation(command, worktree_root, worktree_root, None)
}

fn evaluate_bash_command_without_observation(
    command: &str,
    worktree_root: &Path,
    command_cwd: &Path,
    relative_base: Option<&Path>,
) -> Option<HookOutput> {
    let decision = block_git_branch_ops::evaluate_bash_command(command)
        .or_else(|| block_cd_command::evaluate_bash_command(command, worktree_root))
        .or_else(|| block_file_ops::evaluate_bash_command_in(command, worktree_root, relative_base))
        .or_else(|| block_git_dir_override::evaluate_bash_command_in(command, command_cwd))
        .or_else(|| evaluate_long_pr_ci_polling_sleep(command))
        .or_else(|| evaluate_gwt_key_access(command))
        .or_else(|| github_mutation_policy(command))
        .or_else(|| block_git_push::evaluate_bash_command(command, command_cwd));
    if decision.is_none() {
        record_agent_gh_spend(command, &gwt_core::github_budget::BudgetLedger::global());
    }
    decision
}

/// SPEC #4093 FR-004 / AC-6: an agent pane's `gh` command spends the same
/// GitHub budget gwt's own reads do, so every allowed `gh` segment is counted
/// on the machine-wide ledger under an `agent gh <command> <verb>` source.
/// Counted only, never refused here — refusing an agent's PR operation
/// would break the Ready PR gate (PM ruling on SPEC #4093).
fn record_agent_gh_spend(command: &str, ledger: &gwt_core::github_budget::BudgetLedger) {
    let now = gwt_core::timestamp::UtcTimestamp::now();
    for segment in super::segments::split_command_segments(command) {
        let tokens = command_tokens(&segment);
        let Some(first) = tokens.first().copied() else {
            continue;
        };
        if normalize_command_name(first) != "gh" {
            continue;
        }
        let args = &tokens[1..];
        let quota = gwt_core::github_quota::classify_gh_args(args);
        if quota == gwt_core::github_quota::GitHubQuota::Free {
            continue;
        }
        ledger.record_spawn_from(
            quota,
            &gwt_core::github_budget::agent_spawn_source(args),
            now,
        );
    }
}

pub fn evaluate(event: &HookEvent, worktree_root: &Path) -> Result<HookOutput, HookError> {
    effect_classifier::observe_event(event, worktree_root);
    evaluate_without_observation(event, worktree_root)
}

pub(crate) fn evaluate_without_observation(
    event: &HookEvent,
    worktree_root: &Path,
) -> Result<HookOutput, HookError> {
    if !matches!(
        event.tool_name.as_deref(),
        Some("Bash" | "exec_command" | "functions.exec_command")
    ) {
        return Ok(HookOutput::Silent);
    }
    let Some(command) = event.command() else {
        return Ok(HookOutput::Silent);
    };
    Ok(evaluate_bash_command_without_observation(
        command,
        worktree_root,
        &event.command_cwd(worktree_root),
        event.command_workdir().as_deref(),
    )
    .unwrap_or(HookOutput::Silent))
}

/// What these rules refuse stays refused when another check of the same call
/// failed. Everything else goes on (SPEC hooks-redesign FR-021).
pub(super) fn refusal_after_a_failed_check(input: &str) -> Option<HookOutput> {
    let event = HookEvent::read_from_str(input).ok()??;
    let root = super::worktree::detect_worktree_root();
    evaluate_without_observation(&event, &root)
        .ok()
        .filter(|output| *output != HookOutput::Silent)
}

pub fn handle() -> Result<HookOutput, HookError> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    handle_with_input(&input)
}

pub fn handle_with_input(input: &str) -> Result<HookOutput, HookError> {
    let Some(event) = HookEvent::read_from_str(input)? else {
        return Ok(HookOutput::Silent);
    };
    let root = crate::cli::hook::worktree::detect_worktree_root();
    evaluate(&event, &root)
}

fn evaluate_github_workflow_cli(command: &str) -> Option<HookOutput> {
    for words in executed_argvs(command) {
        let tokens: Vec<_> = words.iter().map(String::as_str).collect();
        let Some(command_name) = tokens.first().copied() else {
            continue;
        };
        if normalize_command_name(command_name) != "gh" {
            continue;
        }

        let mut args = tokens[1..].iter().copied();
        if let Some(subcommand) = next_gh_workflow_word(&mut args) {
            let verb = next_gh_workflow_word(&mut args);
            match subcommand {
                "auth" | "release" => continue,
                "repo" => {
                    let nested = if matches!(verb, Some("autolink" | "deploy-key")) {
                        next_gh_workflow_word(&mut args)
                    } else {
                        None
                    };
                    if !is_blocked_repo_subcommand(verb, nested) {
                        continue;
                    }
                    let trailing: Vec<_> = args.collect();
                    // `create` (alias `new`) and `edit` use -h for homepage.
                    let help_flag = |arg: &str| {
                        arg == "--help"
                            || (arg == "-h" && !matches!(verb, Some("create" | "new" | "edit")))
                    };
                    let help_only = trailing.iter().any(|arg| help_flag(arg))
                        && trailing
                            .iter()
                            .all(|arg| help_flag(arg) || !arg.starts_with('-'));
                    if !help_only {
                        return Some(github_workflow_block_decision(command));
                    }
                }
                "issue" if is_blocked_issue_subcommand(verb) => {
                    return Some(github_workflow_block_decision(command));
                }
                "pr" if is_blocked_pr_subcommand(verb) => {
                    let trailing: Vec<_> = args.collect();
                    let creates_draft = verb == Some("create")
                        && trailing
                            .iter()
                            .any(|arg| matches!(*arg, "--draft" | "-d" | "--draft=true"));
                    let converts_to_draft = verb == Some("ready")
                        && trailing
                            .iter()
                            .any(|arg| matches!(*arg, "--undo" | "--undo=true"));
                    if creates_draft || converts_to_draft {
                        return Some(HookOutput::pre_tool_use_permission(
                            "Draft PRs are prohibited",
                            format!(
                                "{}\n\nBlocked command: {command}",
                                crate::cli::pr::DRAFT_PR_REFUSAL
                            ),
                        ));
                    }
                    return Some(github_workflow_block_decision(command));
                }
                "run" if is_blocked_run_subcommand(verb) => {
                    return Some(github_workflow_block_decision(command));
                }
                _ => {}
            }
        }
    }
    None
}

/// The credential store items gwt keeps for itself: the key that signs the
/// Independent Review check (Issue #8041 AC-3), and the keys and tokens of
/// GitHub Apps and accounts.
const GWT_KEY_SERVICES: &[&str] = &[
    crate::scheduler_review_check::REVIEW_CHECK_KEYCHAIN_SERVICE,
    crate::github_apps::keys::SERVICE,
    crate::github_apps::keys::MODEL_KEY_SERVICE,
    crate::account_homes::COPILOT_KEYCHAIN_SERVICE,
];

/// An agent works for one project with one account, so it neither reads,
/// changes nor dumps those items, and does not ask `gwtd` for what they hold.
/// `git` and `gh` ask by themselves.
fn evaluate_gwt_key_access(command: &str) -> Option<HookOutput> {
    let asks = |words: &Vec<String>| {
        let Some((first, args)) = words.split_first() else {
            return false;
        };
        match normalize_command_name(first).as_str() {
            "security" => args.iter().any(|word| {
                let word = word.to_ascii_lowercase();
                word == "dump-keychain"
                    || GWT_KEY_SERVICES
                        .iter()
                        .any(|service| word.contains(service))
            }),
            "gwtd" => {
                args.first().is_some_and(|word| word == "__internal")
                    && args.get(1).is_some_and(|word| {
                        word == crate::github_apps::seat::CREDENTIAL_COMMAND
                            || word == crate::github_apps::worker::COMMAND
                    })
            }
            _ => false,
        }
    };
    executed_argvs(command).iter().any(asks).then(|| {
        HookOutput::pre_tool_use_permission(
            "\u{1F6AB} gwt's own keys are not readable by agents",
            format!(
                "gwt keeps the key that signs the Independent Review check and the keys of accounts and GitHub Apps in the credential store. Agents do not read, change, or dump them; `git push` and `gh` get what they need by themselves.\n\nBlocked command: {command}"
            ),
        )
    })
}

/// Pure policy diagnosis shared by enforcement and external-skill advisories.
/// It deliberately does not record budget spend or effect observations.
pub(crate) fn github_mutation_policy(command: &str) -> Option<HookOutput> {
    evaluate_github_workflow_cli(command).or_else(|| evaluate_github_mutation_sinks(command))
}

/// The inherited repository flag may precede either the category or its verb.
fn next_gh_workflow_word<'a>(args: &mut impl Iterator<Item = &'a str>) -> Option<&'a str> {
    while let Some(arg) = args.next() {
        if matches!(arg, "-R" | "--repo") {
            args.next();
        } else if !arg.starts_with("--repo=") && !arg.starts_with("-R") {
            return Some(arg);
        }
    }
    None
}

fn evaluate_long_pr_ci_polling_sleep(command: &str) -> Option<HookOutput> {
    let segments = super::segments::split_command_segments(command);
    let has_pr_ci_polling = segments
        .iter()
        .any(|segment| is_pr_ci_polling_segment(segment));
    if !has_pr_ci_polling {
        return None;
    }

    for segment in &segments {
        let tokens = command_tokens(segment);
        if is_long_sleep_segment(&tokens) {
            return Some(long_pr_ci_polling_sleep_block_decision(command));
        }
    }
    None
}

fn is_long_sleep_segment(tokens: &[&str]) -> bool {
    let Some(command_name) = tokens.first().copied() else {
        return false;
    };
    if normalize_command_name(command_name) != "sleep" {
        return false;
    }

    parse_sleep_args_seconds(&tokens[1..]).is_some_and(|seconds| seconds >= 120.0)
}

fn parse_sleep_args_seconds(args: &[&str]) -> Option<f64> {
    let mut total = 0.0;
    let mut parsed_any = false;
    for arg in args {
        let seconds = parse_sleep_duration_seconds(arg)?;
        total += seconds;
        parsed_any = true;
    }
    parsed_any.then_some(total)
}

fn parse_sleep_duration_seconds(duration: &str) -> Option<f64> {
    let duration = duration.trim_matches(|ch| ch == '\'' || ch == '"');
    let (numeric, multiplier) = match duration.chars().last() {
        Some('s') => (&duration[..duration.len() - 1], 1.0),
        Some('m') => (&duration[..duration.len() - 1], 60.0),
        Some('h') => (&duration[..duration.len() - 1], 60.0 * 60.0),
        Some('d') => (&duration[..duration.len() - 1], 24.0 * 60.0 * 60.0),
        _ => (duration, 1.0),
    };
    let value: f64 = numeric.parse().ok()?;
    if value.is_sign_negative() {
        return None;
    }
    Some(value * multiplier)
}

fn is_pr_ci_polling_segment(segment: &str) -> bool {
    let tokens = command_tokens(segment);
    let Some(command_name) = tokens.first().copied().map(normalize_command_name) else {
        return false;
    };

    match command_name.as_str() {
        "gwtd" => matches!(tokens.get(1).copied(), Some("pr" | "actions")),
        "gh" => tokens
            .get(1)
            .copied()
            .is_some_and(|subcommand| matches!(subcommand, "pr" | "run" | "api")),
        _ => false,
    }
}

fn long_pr_ci_polling_sleep_block_decision(command: &str) -> HookOutput {
    HookOutput::pre_tool_use_permission(
        "Long PR/CI polling sleeps are not allowed",
        format!(
            "Do not keep Claude Code idle while waiting for PR or CI state changes.\n\n\
Run JSON operation `pr.checks` with `params.number:<pr>` once. If checks are still pending or queued, post the PR number and the pending check names with \
JSON operation `board.post` and `params.kind:\"status\"` plus `params.body`. In a window launched for an Issue, also declare the wait with \
JSON operation `issue.monitor.wait` and `params.number`, `params.reason`, `params.resume_condition`. Then end the turn instead of sleeping. \
Waiting for checks is not a blocker, so do not report it as blocked.\n\n\
Blocked command: {command}"
        ),
    )
}

fn is_blocked_issue_subcommand(subcommand: Option<&str>) -> bool {
    matches!(
        subcommand,
        Some("create" | "comment" | "close" | "reopen" | "edit" | "delete")
    )
}

fn is_blocked_repo_subcommand(subcommand: Option<&str>, nested: Option<&str>) -> bool {
    match subcommand {
        Some(
            "edit" | "archive" | "unarchive" | "create" | "new" | "delete" | "rename" | "sync"
            | "fork",
        ) => true,
        Some("autolink") => matches!(nested, Some("create" | "new" | "delete")),
        Some("deploy-key") => matches!(nested, Some("add" | "delete")),
        _ => false,
    }
}

fn is_blocked_pr_subcommand(subcommand: Option<&str>) -> bool {
    // Intercept guessed mutation verbs as well as actual gh commands.
    matches!(
        subcommand,
        Some(
            "create"
                | "edit"
                | "ready"
                | "draft"
                | "comment"
                | "merge"
                | "close"
                | "review"
                | "reopen"
        )
    )
}

fn is_blocked_run_subcommand(subcommand: Option<&str>) -> bool {
    matches!(subcommand, Some("rerun" | "cancel" | "delete"))
}

fn github_workflow_block_decision(command: &str) -> HookOutput {
    HookOutput::pre_tool_use_permission(
        "\u{1F6AB} Direct GitHub workflow mutations are not allowed",
        format!(
            "GitHub reads may use direct `gh` commands. Route GitHub writes through gwt JSON-envelope operations so workflow gates and audit state see them.\n\n\
Recommended alternatives:\n\
- Permission stage: autonomous for bounded PM operations. Call the canonical operation directly without an approval stop; each run is audited, shown in Reports and, for lasting changes, left as a keep-or-undo Decide card. It never permits a raw API write or bypasses CI/ownership/reviewer gates. Irreversible third-party destruction, secret exfiltration and unsupported destructive deletion remain unavailable.\n\
- Discussions: JSON operation `discussion.create`\n\
- Repository administration (settings, archive, branch protection, required checks): the owner changes it on GitHub; `pm.capabilities` names where. Prepare the exact difference instead of writing it\n\
- Release metadata: JSON operation `release.metadata.set`; publishing/assets/latest use the existing gated release workflow\n\
- Automatic updates: JSON operation `update.settings.set`\n\
- Issues/SPECs: JSON operations `issue.create`, `issue.edit`, `issue.comment`, `issue.close`, `issue.reopen`, `issue.spec.*`\n\
- PRs: JSON operations `pr.create`, `pr.edit`, `pr.ready`, `pr.comment`, `pr.reopen`, `pr.review.submit`, `pr.review_threads.reply_and_resolve`; authorized `pr.close` uses `pm.operation.execute`\n\
- A merged `work/` branch that the user keeps and GitHub deleted: JSON operation `branch.restore_retained`, for the PM\n\
- Merges: existing merge automation and CI/review gates decide delivery; gwtd has no direct merge operation\n\
- External fork PRs: a delegated PM can use `pr.auto_merge.enable` with the exact PR number, reviewed_head_sha; no instruction or approval id is needed. Repository automation may exclude external forks; if this authorized route is unavailable, a human must merge the PR.\n\
- Actions: JSON operations `actions.rerun` (`run_id` + `failed_only`, or `job_id`) and `actions.cancel` (`run_id`)\n\
Use the corresponding JSON-envelope operation for other writes.\n\n\
Blocked command: {command}"
        ),
    )
}

/// SPEC-3248 P10 (T-212/T-217 core): method-aware GitHub mutation-sink
/// classification. Workflow CLI verbs are handled above; this classifier
/// is the single API write decision and blocks WRITES to the
/// GitHub API regardless of endpoint family — `gh api` with a mutating
/// method (explicit `-X`/`--method` or field-implied POST), `gh release`
/// mutation subcommands, GraphQL mutation documents, and `curl` mutations
/// against a GitHub API host. Read-only calls, including workflow
/// endpoints, stay available. `git push` remains the sanctioned PR handoff
/// path; `block_git_push` decides what it may change. Approved wrapper
/// intents and `hub` coverage are T-217 follow-ups.
fn evaluate_github_mutation_sinks(command: &str) -> Option<HookOutput> {
    for words in executed_argvs(command) {
        let segment = words.join(" ");
        let tokens: Vec<_> = words.iter().map(String::as_str).collect();
        let Some(first) = tokens.first().copied() else {
            continue;
        };
        match normalize_command_name(first).as_str() {
            "gh" => match tokens.get(1).copied() {
                Some("api") if is_mutating_gh_api(&segment, &tokens) => {
                    return Some(github_mutation_block_decision(command));
                }
                Some("release") if is_mutating_release_subcommand(tokens.get(2).copied()) => {
                    return Some(github_mutation_block_decision(command));
                }
                _ => {}
            },
            "curl" if is_mutating_github_curl(&tokens) => {
                return Some(github_mutation_block_decision(command));
            }
            "wget" if is_mutating_github_wget(&tokens) => {
                return Some(github_mutation_block_decision(command));
            }
            "powershell" | "pwsh" if is_mutating_github_powershell(&segment) => {
                return Some(github_mutation_block_decision(command));
            }
            _ => {}
        }
    }
    None
}

pub(crate) fn is_github_remote_mutation(command: &str) -> bool {
    evaluate_github_mutation_sinks(command).is_some()
}

pub(crate) fn targets_github_api(command: &str) -> bool {
    let lowered = command.to_ascii_lowercase();
    lowered.contains("api.github.com") || lowered.contains("uploads.github.com")
}

/// Normalize a method value for comparison (agents habitually quote it).
fn normalize_method(value: &str) -> String {
    value
        .trim_matches(|ch| ch == '\'' || ch == '"')
        .to_ascii_uppercase()
}

/// True when the GraphQL document in the segment contains a mutation
/// OPERATION — not merely the word "mutation" inside a search string or an
/// introspection field. Heuristic: a word-bounded `mutation` keyword
/// followed (after optional name and variable definitions) by `{`.
fn graphql_contains_mutation_operation(segment: &str) -> bool {
    let lowered = segment.to_ascii_lowercase();
    let bytes = lowered.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut search_from = 0;
    while let Some(offset) = lowered[search_from..].find("mutation") {
        let start = search_from + offset;
        let end = start + "mutation".len();
        search_from = end;
        if start > 0 && is_word(bytes[start - 1]) {
            continue;
        }
        if end < bytes.len() && is_word(bytes[end]) {
            continue;
        }
        let mut rest = lowered[end..].trim_start();
        // Optional operation name.
        let name_len = rest
            .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
            .unwrap_or(rest.len());
        rest = rest[name_len..].trim_start();
        // Optional variable definitions.
        if let Some(stripped) = rest.strip_prefix('(') {
            let Some(close) = stripped.find(')') else {
                continue;
            };
            rest = stripped[close + 1..].trim_start();
        }
        if rest.starts_with('{') {
            return true;
        }
    }
    false
}

/// `gh api` method semantics: explicit `-X`/`--method` wins; otherwise any
/// body field (`-f`/`-F`/`--input`) makes gh POST. GraphQL is mutating when
/// the document contains a mutation operation; a file-based query
/// (`--input`) cannot be classified and is refused fail-closed.
fn is_mutating_gh_api(segment: &str, tokens: &[&str]) -> bool {
    if gh_api_target(tokens) == Some("graphql") {
        let opaque_query = tokens
            .iter()
            .any(|token| *token == "--input" || token.starts_with("--input="));
        return opaque_query || graphql_contains_mutation_operation(segment);
    }
    let mut method: Option<String> = None;
    let mut has_body_field = false;
    let mut i = 2;
    while i < tokens.len() {
        let token = tokens[i];
        match token {
            "-X" | "--method" => {
                method = tokens.get(i + 1).map(|value| normalize_method(value));
                i += 2;
                continue;
            }
            "-f" | "--field" | "-F" | "--raw-field" | "--input" => {
                has_body_field = true;
                i += 2;
                continue;
            }
            _ => {}
        }
        // `--flag=value` and attached short-option spellings (`-XPOST`,
        // `-fkey=value`) must not slip past the classifier.
        if let Some(value) = token.strip_prefix("--method=") {
            method = Some(normalize_method(value));
        } else if token.starts_with("--field=")
            || token.starts_with("--raw-field=")
            || token.starts_with("--input=")
        {
            has_body_field = true;
        } else if let Some(cluster) = token
            .strip_prefix('-')
            .filter(|rest| !rest.starts_with('-'))
        {
            for (idx, ch) in cluster.char_indices() {
                match ch {
                    'X' => {
                        let attached = &cluster[idx + 1..];
                        method = if attached.is_empty() {
                            i += 1;
                            tokens.get(i).map(|value| normalize_method(value))
                        } else {
                            Some(normalize_method(attached))
                        };
                        break;
                    }
                    'f' | 'F' => {
                        has_body_field = true;
                        break;
                    }
                    _ => {}
                }
            }
        }
        i += 1;
    }
    match method.as_deref() {
        Some("GET" | "HEAD") => false,
        Some(_) => true,
        None => has_body_field,
    }
}

fn is_mutating_release_subcommand(subcommand: Option<&str>) -> bool {
    matches!(
        subcommand,
        Some("create" | "edit" | "delete" | "delete-asset" | "upload")
    )
}

/// `curl` against a GitHub API host with a mutating method (explicit
/// `-X`/`--request`, or implied by body/upload flags).
fn is_mutating_github_curl(tokens: &[&str]) -> bool {
    let targets_github_api = tokens.iter().any(|token| {
        let lowered = token.to_ascii_lowercase();
        lowered.contains("api.github.com") || lowered.contains("uploads.github.com")
    });
    targets_github_api && is_mutating_curl(tokens)
}

pub(crate) fn curl_remote_mutation(segment: &str) -> Option<bool> {
    let tokens = command_tokens(segment);
    tokens
        .first()
        .is_some_and(|command| normalize_command_name(command) == "curl")
        .then(|| is_mutating_curl(&tokens))
}

fn is_mutating_curl(tokens: &[&str]) -> bool {
    let mut method: Option<String> = None;
    let mut has_body = false;
    let mut forces_get = false;
    let mut i = 1;
    while i < tokens.len() {
        let token = tokens[i];
        match token {
            "-X" | "--request" => {
                method = tokens.get(i + 1).map(|value| normalize_method(value));
                i += 2;
                continue;
            }
            "-G" | "--get" => {
                forces_get = true;
                i += 1;
                continue;
            }
            "-d" | "--data" | "--data-raw" | "--data-binary" | "--data-urlencode" | "--json"
            | "-F" | "--form" | "-T" | "--upload-file" => {
                has_body = true;
                i += 2;
                continue;
            }
            _ => {}
        }
        if let Some(value) = token.strip_prefix("--request=") {
            method = Some(normalize_method(value));
        } else if [
            "--data=",
            "--data-raw=",
            "--data-binary=",
            "--data-urlencode=",
            "--json=",
            "--form=",
            "--upload-file=",
        ]
        .iter()
        .any(|prefix| token.starts_with(prefix))
        {
            has_body = true;
        } else if let Some(cluster) = token
            .strip_prefix('-')
            .filter(|rest| !rest.starts_with('-'))
        {
            // Attached short-option spellings (`-XPUT`, `-sSXPOST`,
            // `-d@body.json`, `-Gd q=x`): scan the cluster; booleans like
            // `G` continue, value-consuming flags end it.
            for (idx, ch) in cluster.char_indices() {
                match ch {
                    'G' => forces_get = true,
                    'X' => {
                        let attached = &cluster[idx + 1..];
                        method = if attached.is_empty() {
                            i += 1;
                            tokens.get(i).map(|value| normalize_method(value))
                        } else {
                            Some(normalize_method(attached))
                        };
                        break;
                    }
                    'd' | 'F' | 'T' => {
                        has_body = true;
                        break;
                    }
                    _ => {}
                }
            }
        }
        i += 1;
    }
    // `-G`/`--get` converts body flags into GET query parameters.
    match method.as_deref() {
        Some("GET" | "HEAD") => false,
        Some(_) => true,
        None => has_body && !forces_get,
    }
}

/// `wget` against a GitHub API host with a mutating method or body flag
/// (P10 transport extension — same classification as curl).
fn is_mutating_github_wget(tokens: &[&str]) -> bool {
    let targets_github_api = tokens.iter().any(|token| {
        let lowered = token.to_ascii_lowercase();
        lowered.contains("api.github.com") || lowered.contains("uploads.github.com")
    });
    if !targets_github_api {
        return false;
    }
    let mut i = 1;
    while i < tokens.len() {
        let token = tokens[i];
        if token == "--method" {
            if let Some(method) = tokens.get(i + 1) {
                if !matches!(normalize_method(method).as_str(), "GET" | "HEAD") {
                    return true;
                }
            }
            i += 2;
            continue;
        }
        if let Some(value) = token.strip_prefix("--method=") {
            if !matches!(normalize_method(value).as_str(), "GET" | "HEAD") {
                return true;
            }
        } else if ["--post-data", "--post-file", "--body-data", "--body-file"]
            .iter()
            .any(|flag| token == *flag || token.starts_with(&format!("{flag}=")))
        {
            return true;
        }
        i += 1;
    }
    false
}

/// PowerShell (`powershell -Command …` / `pwsh -c …`) invoking
/// Invoke-RestMethod / Invoke-WebRequest / irm / iwr against a GitHub API
/// host with a mutation marker (`-Method` POST/PUT/PATCH/DELETE or a
/// `-Body`/`-InFile` payload). Plain GET reads pass.
fn is_mutating_github_powershell(segment: &str) -> bool {
    let lowered = segment.to_ascii_lowercase();
    if !lowered.contains("api.github.com") && !lowered.contains("uploads.github.com") {
        return false;
    }
    let invokes_http = lowered.contains("invoke-restmethod")
        || lowered.contains("invoke-webrequest")
        || contains_word(&lowered, "irm")
        || contains_word(&lowered, "iwr");
    if !invokes_http {
        return false;
    }
    if lowered.contains("-body") || lowered.contains("-infile") {
        return true;
    }
    if let Some(index) = lowered.find("-method") {
        let rest = lowered[index + "-method".len()..].trim_start_matches([' ', ':', '=']);
        let verb: String = rest
            .chars()
            .take_while(|ch| ch.is_ascii_alphabetic())
            .collect();
        return !matches!(verb.as_str(), "get" | "head" | "");
    }
    false
}

/// True when `word` (ASCII) appears with word boundaries in `lowered`.
fn contains_word(lowered: &str, word: &str) -> bool {
    let bytes = lowered.as_bytes();
    let mut start = 0;
    while let Some(pos) = lowered[start..].find(word) {
        let begin = start + pos;
        let end = begin + word.len();
        let before_ok = begin == 0 || !bytes[begin - 1].is_ascii_alphanumeric();
        let after_ok = end >= bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = end;
    }
    false
}

fn github_mutation_block_decision(command: &str) -> HookOutput {
    HookOutput::pre_tool_use_permission(
        "\u{1F6AB} Direct GitHub API mutations are not allowed",
        format!(
            "GitHub writes must go through the canonical gwt operations so the completion/PR gates and audit state see them (SPEC-3248 P10, T-217).\n\n\
Recommended alternatives:\n\
- Permission stage: autonomous for bounded PM operations. Call the canonical operation directly without an approval stop; each run is audited, shown in Reports and, for lasting changes, left as a keep-or-undo Decide card. It never permits a raw API write or bypasses CI/ownership/reviewer gates. Irreversible third-party destruction, secret exfiltration and unsupported destructive deletion remain unavailable.\n\
- Repository administration (settings, archive, branch protection, required checks): the owner changes it on GitHub; `pm.capabilities` names where. Prepare the exact difference instead of writing it\n\
- Discussions: JSON operation `discussion.create`\n\
- PRs: JSON operations `pr.create`, `pr.edit`, `pr.ready`, `pr.comment`, `pr.reopen`, `pr.review.submit`, `pr.review_threads.reply_and_resolve`; authorized `pr.close` uses `pm.operation.execute`\n\
- A merged `work/` branch that the user keeps and GitHub deleted: JSON operation `branch.restore_retained`, for the PM\n\
- Issues/SPECs: JSON operations `issue.create`, `issue.edit`, `issue.comment`, `issue.close`, `issue.reopen`, `issue.spec.*`\n\
- Actions: JSON operations `actions.rerun` and `actions.cancel`\n\
- lifecycle state: JSON operations `intake.outcome.record`, `execution.*`, `verify.*`\n\
- Release metadata: JSON operation `release.metadata.set`; publishing/assets/latest use the existing gated release workflow\n\n\
Blocked command: {command}"
        ),
    )
}

fn command_tokens(segment: &str) -> Vec<&str> {
    let raw: Vec<&str> = segment.split_whitespace().collect();
    let mut start = 0;

    while raw
        .get(start)
        .is_some_and(|token| matches!(*token, "do" | "then"))
    {
        start += 1;
    }

    if raw.get(start) == Some(&"env") {
        start += 1;
    }

    while start < raw.len() && is_env_assignment(raw[start]) {
        start += 1;
    }

    raw[start..].to_vec()
}

fn gh_api_target<'a>(tokens: &'a [&'a str]) -> Option<&'a str> {
    let mut i = 2;
    while i < tokens.len() {
        let token = tokens[i];
        if !token.starts_with('-') {
            return Some(token);
        }

        let consumes_value = matches!(
            token,
            "-H" | "--header"
                | "-f"
                | "--field"
                | "-F"
                | "--raw-field"
                | "-X"
                | "--method"
                | "--input"
                | "--jq"
                | "-q"
                | "--hostname"
                | "--cache"
        );
        i += if consumes_value { 2 } else { 1 };
    }
    None
}

#[cfg(test)]
mod agent_gh_ledger_tests {
    use super::*;

    /// SPEC #4093 AC-6: an allowed agent `gh` command lands on the shared
    /// ledger under an `agent gh ...` source; a free call does not.
    #[test]
    fn allowed_agent_gh_commands_are_counted_on_the_ledger() {
        let temp = tempfile::tempdir().expect("tempdir");
        let ledger = gwt_core::github_budget::BudgetLedger::at(temp.path());
        record_agent_gh_spend("gh api rate_limit", &ledger);
        record_agent_gh_spend(
            "gh api repos/o/r/commits/abc/status && gh pr checks 12",
            &ledger,
        );
        let snapshot = ledger.snapshot(gwt_core::timestamp::UtcTimestamp::now());
        assert_eq!(snapshot.local["core"].calls_last_minute, 1);
        assert_eq!(
            snapshot.local["core"].sources_last_minute["agent gh api repos"],
            1
        );
        assert_eq!(snapshot.local["graphql"].calls_last_minute, 1);
        assert_eq!(
            snapshot.local["graphql"].sources_last_minute["agent gh pr checks"],
            1
        );
    }

    #[test]
    fn read_only_gh_executable_variants_are_allowed_and_accounted() {
        let temp = tempfile::tempdir().expect("tempdir");
        let ledger = gwt_core::github_budget::BudgetLedger::at(temp.path());
        for (command, resource, source) in [
            ("gh issue view 4309", "graphql", "agent gh issue view"),
            ("/usr/bin/gh pr diff 4309", "graphql", "agent gh pr diff"),
            ("gh.exe run watch 123", "core", "agent gh run watch"),
            (
                "./bin/gh api repos/o/r/issues",
                "core",
                "agent gh api repos",
            ),
            (
                "gh api graphql -f query='query { viewer { login } }'",
                "graphql",
                "agent gh api graphql",
            ),
        ] {
            assert!(
                evaluate_bash_command(command, temp.path()).is_none(),
                "{command}"
            );
            record_agent_gh_spend(command, &ledger);
            let snapshot = ledger.snapshot(gwt_core::timestamp::UtcTimestamp::now());
            assert_eq!(
                snapshot.local[resource].sources_last_minute[source], 1,
                "{command}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_long_sleep_before_polling_with_the_other_command_name() {
        assert!(evaluate_bash_command(
            "sleep 280 && /home/me/.gwt/bin/gwtctl pr view 123",
            Path::new("/worktree"),
        )
        .is_some());
    }

    #[test]
    fn blocks_long_sleep_before_gwtd_pr_polling() {
        let decision = evaluate_bash_command(
            "sleep 280 && /Applications/GWT.app/Contents/MacOS/gwtd pr view 123",
            Path::new("/worktree"),
        )
        .expect("expected long PR polling sleep to be blocked");

        assert_eq!(
            decision.summary(),
            "Long PR/CI polling sleeps are not allowed"
        );
        assert!(decision.detail().contains("JSON operation `pr.checks`"));
        // The skills say the same: a wait is declared, not reported as a blocker.
        assert!(decision.detail().contains("`issue.monitor.wait`"));
        assert!(!decision.detail().contains("\"blocked\""));
    }

    #[test]
    fn blocks_long_sleep_before_gh_run_polling() {
        let decision = evaluate_bash_command(
            "sleep 280 && gh run view 123456 --log",
            Path::new("/worktree"),
        )
        .expect("expected long GitHub Actions polling sleep to be blocked");

        assert_eq!(
            decision.summary(),
            "Long PR/CI polling sleeps are not allowed"
        );
    }

    #[test]
    fn allows_short_sleep_before_gwtd_pr_check() {
        let decision =
            evaluate_bash_command("sleep 30 && gwtd pr checks 123", Path::new("/worktree"));

        assert!(decision.is_none());
    }

    #[test]
    fn blocks_repository_settings_writes_but_allows_reads_and_help() {
        for command in [
            "gh repo edit akiojin/gwt --description Updated",
            "gh repo archive akiojin/gwt --yes",
            "gh repo unarchive akiojin/gwt --yes",
            "gh repo edit --help && gh repo archive akiojin/gwt --yes",
        ] {
            let decision = github_mutation_policy(command)
                .unwrap_or_else(|| panic!("expected canonical-write block: {command}"));
            assert!(decision.detail().contains("Permission stage: autonomous"));
            assert!(decision.detail().contains("Repository administration"));
        }
        for command in [
            "gh repo view akiojin/gwt --json description",
            "gh repo list akiojin --limit 1",
            "gh repo edit --help",
            "gh repo archive akiojin/gwt -h",
            "gh repo unarchive --help",
            "gh help repo edit",
        ] {
            assert!(
                github_mutation_policy(command).is_none(),
                "read/help must pass: {command}"
            );
        }
    }

    #[test]
    fn blocks_known_repository_mutations_and_preserves_nested_reads_and_local_selection() {
        for command in [
            "gh repo delete owner/repo --yes",
            "gh repo edit owner/repo -h https://example.com",
            "gh repo rename renamed --yes",
            "gh repo sync owner/repo --force",
            "gh repo create owner/new --private",
            "gh repo create owner/new -h https://example.com",
            "gh repo new owner/new -h https://example.com",
            "gh repo fork owner/repo --clone=false",
            "gh -R owner/repo repo deploy-key add key.pub --allow-write",
            "gh repo deploy-key delete 1",
            "gh repo autolink --repo=owner/repo create TICKET- https://example.com/num",
            "gh repo autolink new TICKET- https://example.com/num",
            "gh repo autolink delete 1 --yes",
        ] {
            assert!(
                github_mutation_policy(command).is_some(),
                "remote mutation must be blocked: {command}"
            );
        }
        for command in [
            "gh repo autolink list -R owner/repo",
            "gh repo autolink -R owner/repo view 1",
            "gh repo deploy-key list --repo owner/repo",
            "gh repo set-default owner/repo",
            "gh repo set-default --unset",
            "gh repo clone owner/repo local-copy",
            "gh repo delete --help",
            "gh repo create --help",
            "gh repo new --help",
            "gh repo autolink create --help",
            "gh repo deploy-key delete 1 -h",
        ] {
            assert!(
                github_mutation_policy(command).is_none(),
                "read/help/local selection must pass: {command}"
            );
        }
    }

    #[test]
    fn github_write_denials_name_the_scoped_recovery_routes() {
        for command in [
            "gh pr reopen 17",
            "gh api -X PATCH repos/akiojin/gwt/releases/17",
        ] {
            let decision = github_mutation_policy(command).expect("GitHub write is blocked");
            for route in [
                "Permission stage: autonomous",
                "Repository administration",
                "release.metadata.set",
                "pr.reopen",
                "pr.review.submit",
            ] {
                assert!(
                    decision.detail().contains(route),
                    "missing {route}: {command}"
                );
            }
        }
    }

    // SPEC-3248 P10 (T-212/T-217 core): GitHub API mutations are blocked
    // regardless of endpoint family; reads stay available.
    #[test]
    fn blocks_mutating_gh_api_and_allows_reads() {
        for command in [
            "gh api -X POST repos/o/r/git/refs -f ref=refs/heads/x -f sha=abc",
            "gh api --method DELETE repos/o/r/releases/123",
            "gh api -X PUT repos/o/r/branches/main/protection --input p.json",
            "gh api -f name=bug repos/o/r/labels",
            "gh api -X PATCH repos/o/r/contents/README.md",
            "gh api --method=DELETE repos/o/r/releases/123",
            "gh api --field=name=bug repos/o/r/labels",
            "gh api -XPOST repos/o/r/forks",
            "gh api -fkey=value repos/o/r/forks",
        ] {
            let decision = evaluate_bash_command(command, Path::new("/worktree"))
                .unwrap_or_else(|| panic!("expected block: {command}"));
            assert_eq!(
                decision.summary(),
                "\u{1F6AB} Direct GitHub API mutations are not allowed",
                "{command}"
            );
            assert!(decision.detail().contains("T-217"), "{command}");
        }

        for command in [
            "gh api repos/o/r",
            "gh api repos/o/r/git/refs/heads/main",
            "gh api -X GET repos/o/r/releases",
            "gh api rate_limit",
            "gh api -XGET search/code -f q=foo",
            "gh api -X \"GET\" repos/o/r/releases",
        ] {
            assert!(
                evaluate_bash_command(command, Path::new("/worktree")).is_none(),
                "read must pass: {command}"
            );
        }
    }

    #[test]
    fn blocks_graphql_mutations_and_release_writes_but_not_reads() {
        for command in [
            r#"gh api graphql -f query='mutation { enablePullRequestAutoMerge(input: {}) { clientMutationId } }'"#,
            r#"gh api graphql -f query='mutation AddStar($id: ID!) { addStar(input: {starrableId: $id}) { clientMutationId } }'"#,
            "gh api graphql --input req.json",
            "gh release create v1.0.0 --notes x",
            "gh release delete v1.0.0 --yes",
            "gh release edit v1.0.0 --draft=false",
            "gh release upload v1.0.0 dist.tar.gz",
        ] {
            let decision = evaluate_bash_command(command, Path::new("/worktree"))
                .unwrap_or_else(|| panic!("expected block: {command}"));
            assert_eq!(
                decision.summary(),
                "\u{1F6AB} Direct GitHub API mutations are not allowed",
                "{command}"
            );
        }

        for command in [
            "gh release list --repo akiojin/gwt --limit 1",
            "gh release view v1.0.0",
            "gh release download v1.0.0",
            r#"gh api graphql -f query='query { viewer { login } }'"#,
            r#"gh api graphql -f query='query { search(query: "mutation sink", type: DISCUSSION, first: 5) { discussionCount } }'"#,
            r#"gh api graphql -f query='query { __schema { mutationType { name } } }'"#,
        ] {
            assert!(
                evaluate_bash_command(command, Path::new("/worktree")).is_none(),
                "read must pass: {command}"
            );
        }
    }

    #[test]
    fn blocks_curl_mutations_against_github_api_but_not_reads() {
        for command in [
            "curl -X POST https://api.github.com/repos/o/r/merges -d '{}'",
            "curl --request PUT https://api.github.com/repos/o/r/branches/main/protection",
            "curl -d '{\"query\":\"mutation{}\"}' https://api.github.com/graphql",
            "curl -T asset.zip https://uploads.github.com/repos/o/r/releases/1/assets",
            "curl --request=PUT https://api.github.com/repos/o/r/branches/main/protection",
            "curl --json='{}' https://api.github.com/repos/o/r/merges",
            "curl -XPUT https://api.github.com/repos/o/r/pulls/1/merge",
            "curl -sSXPOST https://api.github.com/repos/o/r/forks",
            "curl https://api.github.com/repos/o/r/forks -d@body.json",
        ] {
            let decision = evaluate_bash_command(command, Path::new("/worktree"))
                .unwrap_or_else(|| panic!("expected block: {command}"));
            assert_eq!(
                decision.summary(),
                "\u{1F6AB} Direct GitHub API mutations are not allowed",
                "{command}"
            );
        }

        for command in [
            "curl https://api.github.com/repos/o/r",
            "curl -s -I https://example.com/upload -X POST",
            "curl -X POST https://internal.example.com/hook",
            "curl -G https://api.github.com/search/code -d q=foo",
            "curl -Gd q=foo https://api.github.com/search/code",
            "curl -X 'GET' https://api.github.com/repos/o/r",
        ] {
            assert!(
                evaluate_bash_command(command, Path::new("/worktree")).is_none(),
                "must pass: {command}"
            );
        }
    }

    // P10 transport extension (T-217): wget and PowerShell mutations
    // against the GitHub API are classified like curl; reads pass.
    #[test]
    fn blocks_wget_and_powershell_github_mutations_but_not_reads() {
        for command in [
            "wget --method=PUT https://api.github.com/repos/o/r/branches/main/protection",
            "wget --method PUT https://api.github.com/repos/o/r/branches/main/protection",
            "wget --post-data='{}' https://api.github.com/repos/o/r/merges",
            "wget --post-file=body.json https://api.github.com/repos/o/r/issues",
            "wget --body-data='{}' --method=PATCH https://api.github.com/repos/o/r/contents/x",
            r#"powershell -Command "Invoke-RestMethod -Uri https://api.github.com/repos/o/r/merges -Method Put""#,
            r#"pwsh -c "irm https://api.github.com/repos/o/r/forks -Method Post""#,
            r#"powershell -Command "iwr -Uri https://uploads.github.com/repos/o/r/releases/1/assets -Body $b""#,
        ] {
            let decision = evaluate_bash_command(command, Path::new("/worktree"))
                .unwrap_or_else(|| panic!("expected block: {command}"));
            assert_eq!(
                decision.summary(),
                "\u{1F6AB} Direct GitHub API mutations are not allowed",
                "{command}"
            );
        }

        for command in [
            "wget https://api.github.com/repos/o/r",
            "wget https://example.com/file.tar.gz",
            "wget --post-data='{}' https://internal.example.com/hook",
            r#"powershell -Command "irm https://api.github.com/repos/o/r""#,
            r#"powershell -Command "Get-Process | Sort-Object CPU""#,
            r#"pwsh -c "Invoke-RestMethod -Uri https://internal.example.com/x -Method Post""#,
        ] {
            assert!(
                evaluate_bash_command(command, Path::new("/worktree")).is_none(),
                "must pass: {command}"
            );
        }
    }

    // git push stays sanctioned — it is the PR handoff path. What it may
    // change is `block_git_push`'s to decide.
    #[test]
    fn git_push_stays_allowed() {
        assert!(
            evaluate_bash_command("git push origin work/issue-1", Path::new("/worktree")).is_none()
        );
    }
}
