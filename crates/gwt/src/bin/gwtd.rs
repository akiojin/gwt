use std::{io::IsTerminal, path::PathBuf, process::ExitCode};

#[cfg(windows)]
#[path = "gwtd/windows_verification_recovery.rs"]
mod windows_verification_recovery;

// Issue #3675: unit tests must never reach the real GitHub API. Armed before
// any test runs; unsandboxed ProcessKind::Gh spawns then fail explicitly.
// SAFETY(pre-main): only stores a relaxed AtomicBool.
#[cfg(test)]
#[ctor::ctor(unsafe)]
fn forbid_real_gh_in_tests() {
    gwt_core::process_console::forbid_unsandboxed_gh_spawns_for_tests();
}

#[cfg(unix)]
fn run_seat_host() -> ExitCode {
    match gwt_terminal::seat_host::run_from_stdin() {
        Ok(()) => ExitCode::SUCCESS,
        // The owner already received the reason.
        Err(_) => ExitCode::FAILURE,
    }
}

#[cfg(not(unix))]
fn run_seat_host() -> ExitCode {
    eprintln!("seat hosts are not supported on this platform yet");
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    gwt::end_on_panic();
    // Issue #8121: one command reads the Work list several times; decode it once.
    gwt_core::workspace_projection::enable_work_items_shared_reads();
    let argv: Vec<String> = std::env::args().collect();
    #[cfg(windows)]
    if let Some(code) = windows_verification_recovery::run_private_role(&argv, |input| {
        dispatch_json_envelope("gwtd", input)
    }) {
        return ExitCode::from(code.clamp(0, 255) as u8);
    }
    if let Some(code) = gwt::cli::run_feedback_private_role(&argv) {
        // A bounded private owner may still have an unobserved bookkeeping
        // thread. This role must not enter ordinary startup or join that I/O.
        std::process::exit(code.clamp(0, 255));
    }
    if argv.get(1).map(String::as_str)
        == Some(gwt::cli::verification_record::interruption::WATCHDOG_ARG)
    {
        return match argv.as_slice() {
            [_, _, worktree, record_id] => {
                match gwt::cli::verification_record::interruption::run_watchdog(
                    std::path::Path::new(worktree),
                    record_id,
                ) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(_) => ExitCode::FAILURE,
                }
            }
            _ => ExitCode::FAILURE,
        };
    }
    // Issue #3631: bound launches host their PTY start gate here rather than in
    // the GUI front door, because only a console subsystem image is attached to
    // the pane's pseudoconsole. Handle it before anything else touches stdio.
    if argv.get(1).map(String::as_str) == Some(gwt::pty_start_gate::PTY_START_GATE_ARG) {
        let exit_code = match gwt_terminal::pty::run_start_gate_from_env() {
            Ok(exit_code) => exit_code,
            Err(error) => {
                eprintln!("PTY start gate failed: {error}");
                1
            }
        };
        std::process::exit(exit_code.clamp(0, 255));
    }
    // Issue #9051: this process owns one seat's PTY for the rest of its life.
    if argv.get(1).map(String::as_str) == Some(gwt::seat_host::SEAT_HOST_ARG) {
        return run_seat_host();
    }
    // Issue #9051: this process serves the whole terminal, not one project.
    if argv.get(1).map(String::as_str) == Some(gwt::terminal_gwtd::TERMINAL_GWTD_ARG) {
        return match gwt::terminal_gwtd::run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("terminal gwtd failed: {error}");
                ExitCode::FAILURE
            }
        };
    }
    gwt::seat_host::follow_moved_runtime_state();
    match argv.get(1).map(String::as_str) {
        Some("-V" | "--version" | "version") => {
            println!("gwtd {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some("-h" | "--help") => {
            // SPEC-1942 T-204: `gwtd --help <family>` shows family-scoped help.
            if let Some(family) = argv.get(2).map(String::as_str) {
                if let Some(help_text) = family_help(family) {
                    print!("{help_text}");
                    return ExitCode::SUCCESS;
                }
            }
            print_help();
            return ExitCode::SUCCESS;
        }
        None if std::io::stdin().is_terminal() => {
            print_help();
            return ExitCode::SUCCESS;
        }
        None => {}
        _ => {}
    }

    // SPEC #3700 FR-002 / Issue #4145 AC-1: measure this operation's duration
    // when the GUI has already established perf collection on this HOME.
    //
    // `gwtd` deliberately never creates the perf log: it runs once per hook,
    // per agent call and per contract test, and
    // `crates/gwt/tests/workspace_cli_test.rs` asserts that a forwarded
    // `workspace.update` leaves the container HOME byte-identical. Creating a
    // daily log there would be exactly the read-repair that contract forbids.
    // Fail-open besides: a disabled kill switch or an unwritable log leaves
    // every later `record_*` call a no-op.
    gwt::perf::install_appending_to_established_log_from_settings();

    // PM agent instruction discovery remains in runtime; this short-lived
    // gateway resolves all operations and legacy cwd-based hooks in its
    // canonical project checkout. No environment variable can redirect it.
    if let Some(worktree) = std::env::current_dir()
        .ok()
        .and_then(|cwd| gwt::pm_registry::pm_worktree_for_runtime_dir(&cwd))
    {
        if let Err(error) = std::env::set_current_dir(&worktree) {
            eprintln!("cannot resolve PM project directory: {error}");
            return ExitCode::FAILURE;
        }
    }

    // github-identity-separation FR-010: a project whose agents have their own
    // GitHub Apps writes with them from here on.
    if let Ok(root) = std::env::current_dir() {
        gwt::github_apps::identity::install(root);
    }

    let code = match argv.get(1).map(String::as_str) {
        None => run_json_envelope_cli(&argv),
        Some(_) if is_allowed_argv_exception(&argv) => {
            let mut env = gwt::cli::DefaultCliEnv::new_for_hooks();
            gwt::cli::dispatch(&mut env, &argv)
        }
        _ => {
            eprint!("{}", json_only_argv_message(&argv));
            2
        }
    };
    ExitCode::from(code.clamp(0, 255) as u8)
}

fn print_help() {
    print!("{}", format_global_help());
}

fn format_global_help() -> String {
    let mut help = String::new();
    help.push_str(&format!("gwtd {}\n", env!("CARGO_PKG_VERSION")));
    help.push_str("Headless CLI for gwt agent, hook, and workflow automation.\n\n");
    help.push_str("Usage: gwtd < stdin-json-envelope\n");
    help.push_str("       gwtd hook event <Event>   Managed hook transport exception\n");
    help.push_str("       gwtd --help <command>   Show subcommands for a family\n\n");
    help.push_str("Commands:\n");
    help.push_str(&gwt::cli::operation_catalog::family_index(FAMILY_SUMMARIES));
    help.push('\n');
    help.push_str("Every family help ends with its complete operation list, generated from\n");
    help.push_str("the operation catalog. `pm.capabilities` returns the whole catalog as JSON:\n");
    help.push_str("  gwtd <<'JSON'\n");
    help.push_str("  {\"schema_version\":1,\"operation\":\"pm.capabilities\",\"params\":{}}\n");
    help.push_str("  JSON\n");
    help
}

/// One-line description per help family, in display order. The rows are
/// rendered by `operation_catalog::family_index`, which also lists a catalog
/// family this table has not described yet (Issue #7522).
const FAMILY_SUMMARIES: &[(&str, &str)] = &[
    ("issue", "Manage GitHub Issues and SPEC sections"),
    (
        "scheduler",
        "Run the queued Issues in the order the PM decides",
    ),
    ("pr", "Manage pull requests, reviews, checks, threads"),
    (
        "actions",
        "Read logs, re-run failures, and cancel GitHub Actions runs",
    ),
    ("board", "Read/write the coordination Board (SPEC-1974)"),
    (
        "handover",
        "Read the conversation a Session took over, and leave notes for the next",
    ),
    ("hook", "Dispatch Claude Code / Codex hook events"),
    ("index", "Manage the local search index"),
    (
        "search",
        "Semantic search over SPECs, Issues, files, memory",
    ),
    ("memory", "Append reusable project memory"),
    ("lessons", "Legacy alias for memory add"),
    ("mobile", "Disable mobile access in the running GUI"),
    ("discuss", "gwt-discussion exit CLI (SPEC-1935)"),
    ("discussion", "Persist/update Git-managed discussion notes"),
    ("plan", "gwt-plan-spec exit CLI (SPEC-1935)"),
    ("build", "gwt-execute exit CLI (SPEC-1935)"),
    ("register", "gwt-register-issue exit CLI (SPEC-2784)"),
    ("pane", "Inspect and control live agent panes"),
    (
        "pm",
        "PM agent diagnostics and steering, e.g. pm.message.send (SPEC-3431)",
    ),
    (
        "provider",
        "Free quota reset proposals and native user consent",
    ),
    (
        "container",
        "List the Docker Compose containers of a project and change one",
    ),
    (
        "workspace",
        "Update Work current projection and summary journal",
    ),
    ("update", "Check / apply gwt updates"),
    ("daemon", "Long-running runtime daemon (SPEC-2077)"),
    ("errors", "List host-wide persistent error ledger rows"),
    (
        "perf",
        "Summarize the always-on performance log (SPEC-3700)",
    ),
    ("agent", "Inspect and reconcile the agent registry"),
    ("branch", "Prune merged work branches"),
    (
        "concern",
        "Track, measure, and resolve user concerns (SPEC #4320)",
    ),
    (
        "decision",
        "Register, bundle, answer, and defer decisions in the project decision queue (Issue #7742)",
    ),
    (
        "design",
        "Read the project's design rules and check a design by them",
    ),
    ("diagnostics", "Host CPU diagnostics"),
    (
        "execution",
        "Settle and recover the Execution Control Record",
    ),
    ("feedback", "Report gwt friction and track its intake"),
    ("fleet", "Inventory agent processes and dispose of orphans"),
    ("github", "Read the GitHub API budget"),
    ("intake", "Record an intake session outcome (SPEC-3248)"),
    ("metrics", "Read today's landed work from the running gwt"),
    (
        "project",
        "Read or choose the project execution environment",
    ),
    ("release", "Release status, metadata, and update deferral"),
    ("repository", "Repository settings and required checks"),
    (
        "settings",
        "Read and change the running gwt's settings (registered PM)",
    ),
    (
        "spec",
        "Find a specification's code, a file's specifications, and record which one a change follows",
    ),
    ("usage", "Refresh AI tool usage in the running gwt"),
    ("verify", "Plan and run recorded verification"),
    ("workflow", "Workflow policy bypass mode"),
    ("worktree", "Reclaim worktree build artifacts"),
];

/// SPEC-1942 T-204: render family-scoped help text. Returns `None` for
/// unknown families so the caller can fall back to the global help.
///
/// Issue #7522: the hand-written text describes a family; the operation list
/// that closes every family help is generated from the operation catalog, so
/// no dispatched operation can be missing from it. A catalog family without
/// hand-written text gets a generated page instead of the global fallback.
fn family_help(family: &str) -> Option<String> {
    // `lessons` is the legacy spelling of the `memory` family.
    let catalog_family = if family == "lessons" {
        "memory"
    } else {
        family
    };
    let operations = gwt::cli::operation_catalog::family_operations_section(catalog_family);
    match (described_family_help(family), operations) {
        (Some(described), Some(operations)) => Some(format!("{described}\n{operations}")),
        (Some(described), None) => Some(described),
        (None, Some(operations)) => Some(format!(
            "{}\n{operations}",
            format_undescribed_family_help(family)
        )),
        (None, None) => None,
    }
}

/// Header of a family that has no hand-written help text.
fn format_undescribed_family_help(family: &str) -> String {
    let summary = FAMILY_SUMMARIES
        .iter()
        .find(|(described, _)| *described == family)
        .map_or("JSON envelope operations", |(_, summary)| summary);
    [
        format!("{family}.* — {summary} via JSON envelope.").as_str(),
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"<operation>\",\"params\":{}}",
        "  JSON",
        "",
    ]
    .join("\n")
}

fn described_family_help(family: &str) -> Option<String> {
    match family {
        "issue" => Some(format_issue_help()),
        "scheduler" => Some(format_scheduler_help()),
        "pr" => Some(format_pr_help()),
        "actions" => Some(format_actions_help()),
        "board" => Some(format_board_help()),
        "hook" => Some(format_hook_help()),
        "index" => Some(format_index_help()),
        "search" => Some(format_search_help()),
        "memory" | "lessons" => Some(format_memory_help()),
        "discuss" => Some(format_discuss_help()),
        "discussion" => Some(format_discussion_help()),
        "plan" => Some(format_plan_help()),
        "build" => Some(format_build_help()),
        "execution" => Some(format_execution_help()),
        "verify" => Some(format_verify_help()),
        "register" => Some(format_register_help()),
        "pane" => Some(format_pane_help()),
        "pm" => Some(format_pm_help()),
        "provider" => Some(format_provider_help()),
        "workspace" => Some(format_workspace_help()),
        "update" => Some(format_update_help()),
        "daemon" => Some(format_daemon_help()),
        "errors" => Some(format_errors_help()),
        "perf" => Some(format_perf_help()),
        _ => None,
    }
}

fn format_perf_help() -> String {
    [
        "perf.* — Always-on performance log aggregation via JSON envelope (SPEC-3700 FR-007).",
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"perf.summary\",\"params\":{\"since\":\"2026-09-08T00:00:00Z\"}}",
        "  JSON",
        "",
        "Operations:",
        "  perf.summary                            p50 / p95 / worst per stream and target",
        "  perf.startup                            Latest startup phases and first-frame budget",
        "  perf.violations                         Sustained budget violations of the period",
        "",
        "Key params:",
        "  since                                   Optional RFC3339 lower bound; omitted reads all",
        "  stream                                  Optional ui | op | resource filter",
        "  target                                  Optional substring the target must contain",
        "",
        "Notes:",
        "  - Perf logs live at ~/.gwt/logs/perf/perf-YYYY-MM-DD.jsonl.",
        "  - `route:*` targets are user-facing paths; `gwtd:*` targets are operations.",
        "  - `missing_routes` names instrumented routes with no sample in the period.",
        "  - Both operations are read-only and never perturb what they measure.",
        "",
    ]
    .join("\n")
}

fn format_workspace_help() -> String {
    [
        "workspace.* — Update Work current projection and summary journal via JSON envelope.",
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"workspace.update\",\"params\":{\"purpose\":\"<work purpose>\",\"current_focus\":\"<current work>\"}}",
        "  JSON",
        "",
        "Operations:",
        "  workspace.update                       Set Work status fields and Agent purpose/focus",
        "  workspace.create | workspace.ensure    Create or ensure a Work assignment",
        "  workspace.join | workspace.candidates  Join/list Work candidates",
        "  workspace.work_prune                   Repair stale Works: close closed-owner Works,",
        "                                         discard orphaned placeholders, detach container",
        "                                         refs owned by another canonical Work",
        "  workspace.work_repair                  Refold one Work's portable container aliases",
        "                                         from accepted source evidence (dry-run default)",
        "  workspace.projection_list              List Workspace projections (--stale/--all)",
        "  workspace.projection_prune             Archive/delete stale Workspace projections",
        "  workspace.store_consolidate            Move durable Workspace state to the split root",
        "",
        "Key params:",
        "  purpose                                Short Agent/window title purpose",
        "  current_focus                          Current phase/activity",
        "  agent_session                          Defaults to GWT_SESSION_ID when omitted",
        "  ids                                    Scope work_prune/projection_prune to these ids",
        "  work_id                                Existing Work for work_repair",
        "  dry_run                                work_prune/projection_prune/work_repair default",
        "                                         to dry-run; pass false to apply",
        "",
        "Resolving an ambiguous execution container:",
        "  1. workspace.candidates                List the Works on this container",
        "  2. workspace.work_prune {\"ids\":[<stale Work id>]}   Detach the stale ref (dry-run first)",
        "  3. workspace.join {\"workspace_id\":<canonical Work id>}  Attach explicitly if needed",
        "",
    ]
    .join("\n")
}

fn format_errors_help() -> String {
    [
        "errors.* — Host-wide persistent error ledger via JSON envelope.",
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"errors.list\",\"params\":{\"since\":\"2026-08-30T00:00:00Z\"}}",
        "  JSON",
        "",
        "Operations:",
        "  errors.list                             List errors recorded at or after `since`",
        "",
        "Key params:",
        "  since                                   Optional RFC3339 timestamp; omitted uses all dates",
        "  scope                                   project (default), host, unknown, or all",
        "  project_root                            Match project rows only; excludes host/unknown",
        "",
        "Notes:",
        "  - Scope project selects the current project (default).",
        "  - Ledger files live at ~/.gwt/logs/errors/YYYY-MM-DD.jsonl.",
        "  - Live rows are also published on the daemon `errors` channel.",
        "",
    ]
    .join("\n")
}

fn format_daemon_help() -> String {
    [
        "daemon.* — Long-running runtime daemon operations via JSON envelope.",
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"daemon.status\",\"params\":{}}",
        "  JSON",
        "",
        "Operations:",
        "  daemon.start                            Bootstrap and serve the runtime daemon",
        "  daemon.status                           Probe the daemon endpoint",
        "  daemon.stop_seats                        End every agent that runs in a seat host",
        "  daemon.subscribe                         Subscribe to daemon broadcast channels",
        "",
        "Key params:",
        "  channels                                Required for daemon.subscribe",
        "  project_root                            Optional for daemon.subscribe; selects the",
        "                                          project authority instead of caller cwd",
        "  timeout_seconds                         Optional for daemon.subscribe; ends the",
        "                                          stream so a loop can reconcile and resume",
        "",
        "Notes:",
        "  - Listens on a Unix domain socket (Unix) or a named pipe (Windows) per RuntimeScope.",
        "  - Endpoint metadata is persisted under ~/.gwt/projects/<repo>/runtime/daemon/.",
        "  - An explicit project_root must resolve to an existing directory; invalid roots",
        "    fail closed and never fall back to cwd. Omitting it preserves cwd resolution.",
        "  - SIGINT / SIGTERM (Unix) or Ctrl-C / Ctrl-Break / console close (Windows) trigger",
        "    graceful shutdown + endpoint file removal.",
        "  - `status` reports `probe=ok uptime=<s>s channels=<n> connections=<n>` when the",
        "    daemon answers a `ClientFrame::Status` request within 1s, or `probe=failed:<reason>`",
        "    when the endpoint file is stale or unreachable.",
        "",
    ]
    .join("\n")
}

fn format_issue_help() -> String {
    [
        "issue.* — Manage GitHub Issues and SPEC sections via JSON envelope.",
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"issue.view\",\"params\":{\"number\":123}}",
        "  JSON",
        "",
        "Operations:",
        "  issue.view | issue.comments | issue.linked_prs",
        "  issue.create | issue.comment | issue.label",
        "  issue.spec.read | issue.spec.section | issue.spec.edit",
        "  issue.spec.create | issue.spec.list | issue.spec.pull",
        "  issue.spec.repair | issue.spec.rename | issue.spec.audit",
        "  issue.spec.lint | issue.spec.inspection.complete",
        "  issue.cache.repair",
        "",
        "Key params:",
        "  number, title, section, body, labels, refresh",
        "  action=add|remove, labels               issue.label; remove accepts one label",
        "  confirm_queue                         Confirm removal of hold",
        "  confirm_auto_merge                    Deprecated, ignored",
        "  structured                             Treat issue.spec body as structured JSON",
        "  replace                                Replace structured SPEC section instead of merging",
        "  all, numbers                           Controls issue.spec.pull",
        "  state=closed|open|all                 issue.spec.audit scope; reports SPECs",
        "                                        whose tasks section has checkbox-less",
        "                                        task rows (defaults to closed)",
        "  sections[], snapshot, directive_epoch, phase_slice",
        "                                        issue.spec.lint runs the deterministic",
        "                                        artifact lint (numbering, traceability,",
        "                                        supersede notes, marker/roundtrip) and,",
        "                                        unless snapshot=false, finalizes the Intake",
        "                                        Inspection Snapshot and seeds the Finding",
        "                                        Disposition Ledger; exits 1 on a critical",
        "                                        finding. issue.spec.inspection.complete then",
        "                                        checks the GitHub-entity readback per section",
        "                                        and refuses undisposed critical findings",
        "",
    ]
    .join("\n")
}

fn format_scheduler_help() -> String {
    [
        "scheduler.* — Run the queued Issues in the order the PM decides.",
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"scheduler.status\",\"params\":{}}",
        "  JSON",
        "",
        "Operations:",
        "  scheduler.status | scheduler.priority.move",
        "  scheduler.priority.set | scheduler.config.set",
        "  scheduler.profiles | scheduler.profiles.set",
        "  scheduler.launch_now | scheduler.stop",
        "  scheduler.failover | scheduler.requeue",
        "  scheduler.questions | scheduler.question.answer",
        "  scheduler.timing | scheduler.merges | scheduler.tools",
        "  scheduler.incident.read | scheduler.incident.open",
        "  scheduler.incident.close",
        "  scheduler.wait | scheduler.wait.invalidate",
        "  scheduler.quota_hold.list | scheduler.quota_hold.clear",
        "  scheduler.reconcile | scheduler.release_idle",
        "",
        "Key params:",
        "  project_root                          Optional Issues project scope",
        "  number, position                      Move one priority (head or numeric index)",
        "  reason, claim_id, delivery_id, window_id  scheduler.stop identity + audit",
        "  number, reason                        scheduler.requeue releases a dead",
        "                                        agent_failed / launch_failed hold, or a",
        "                                        daemon-reported blocked_by_claim hold",
        "  reason, resume_condition, clear       scheduler.wait declares that the",
        "                                        current launch is waiting (stuck detection",
        "                                        pauses, max 3h); clear=true when resumed",
        "  number, reason, by?                   scheduler.wait.invalidate: the PM",
        "                                        voids a wait whose condition no longer",
        "                                        holds; stuck detection resumes next scan",
        "  provider, reason                      scheduler.quota_hold.clear releases a",
        "                                        provider-wide quota hold (e.g. codex / claude;",
        "                                        any agent id the hold is keyed by)",
        "  number?, dry_run                      scheduler.release_idle frees the slots",
        "                                        of idle windows (review verdict published /",
        "                                        settled execution / dead binding) and closes",
        "                                        their panes; dry_run reports only",
        "  issue_numbers                         Replace the complete priority order",
        "  enabled=false, autonomous_mode=false  Safe Issues kill switches",
        "  max_active                            Positive concurrent-agent limit",
        "  launch_agent                          Switch the saved launch profile's agent",
        "                                        (codex / claude); model resets to default",
        "  handoff_id, answer                    Answer one parked autonomous question",
        "  enabled=true / autonomous_mode=true   Only the screen or this project's registered",
        "                                        PM turns these on; what a person turned off",
        "                                        on the screen, only a person turns on again",
        "",
    ]
    .join("\n")
}

fn format_pr_help() -> String {
    [
        "pr.* — Manage pull requests, reviews, checks, and threads via JSON envelope.",
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"pr.view\",\"params\":{\"number\":123}}",
        "  JSON",
        "",
        "Operations:",
        "  pr.current | pr.list | pr.view | pr.checks | pr.reviews | pr.review_threads",
        "  pr.create | pr.edit | pr.ready | pr.close | pr.comment",
        "  pr.update_branch | pr.review_threads.reply_and_resolve | pr.review_target.record",
        "",
        "Key params:",
        "  number, base, head, title, body, labels, add_labels, comment",
        "  pr.create: creates a verified Ready PR; Draft PRs are prohibited.",
        "  pr.edit: base alone is a valid update; existing edit authority applies.",
        "  pr.close: number and optional comment; preserves the branch.",
        "  pr.review_target.record: number of the PR that delivers the Issue you own, when",
        "  it is from another branch than your work branch; run it again after each push.",
        "  pr.review_threads.reply_and_resolve: number, body (plain text), optional thread_id.",
        "  thread_id selects one thread; omitted, processes all unresolved threads.",
        "  Unknown thread_id and JSON array bodies are rejected before mutations.",
        "",
    ]
    .join("\n")
}

fn format_actions_help() -> String {
    [
        "actions.* — Read GitHub Actions logs and manage runs via JSON envelope.",
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"actions.logs\",\"params\":{\"run_id\":123}}",
        "  JSON",
        "",
        "Operations:",
        "  actions.logs                            Print raw run logs",
        "  actions.job_logs                        Print job logs (ANSI stripped; failed_only, context_lines)",
        "  actions.rerun                           Re-run a failed run or a single failed job",
        "  actions.cancel                          Request cancellation of a queued or in-progress run",
        "  actions.queued                          List queued runs without jobs, with elapsed age_seconds",
        "  actions.diagnostic.observe              Inspect the fixed historical Windows profile or request",
        "  actions.diagnostic.request              Reserve and submit that fixed profile once",
        "  actions.diagnostic.cancel               Cancel the exact bound live run once",
        "  actions.diagnostic.policy.status        Read fixed akiojin/gwt diagnostic permission and token",
        "  actions.diagnostic.policy.add           Allow windows-diagnostic.yml with exact scoped authority",
        "  actions.diagnostic.policy.rollback      Undo only the diagnostic permission added by its receipt",
        "  actions.release_policy.status           Read current release permission, CAS token and recovery",
        "  actions.release_policy.add              Allow prepare-release.yml for this repository only",
        "  actions.release_policy.rollback         Undo a successful add with unchanged post-state",
        "",
        "Key params:",
        "  run_id, job_id",
        "  failed_only  actions.rerun with run_id: re-run only the failed jobs",
        "  request_id (UUID), expected_token, reason   Fixed workflow policy mutations",
        "  instruction_id | approval_id              Optional scoped human authority; omit for audited autonomous PM runs",
        "  added_by                                  rollback: the original successful add request_id",
        "  profile_id, expected_profile_digest        Fixed diagnostic profile; request_id is a UUID",
        "  expected_run_id, expected_revision         Diagnostic cancellation requires current binding",
        "  preexecution_of, expected_predecessor_revision   One correction after verified NoStart only",
        "",
        "Notes:",
        "  actions.rerun refuses a run_id/job_id the current repository does not own.",
        "  actions.cancel refuses completed runs and a run_id the current repository does not own.",
        "  actions.queued takes no params.",
        "  Prefer job_id so one flaky check does not re-run every job in the run.",
        "  Release policy uses stdin JSON only and preserves other workflow permissions.",
        "  Read status first; a verified checkout CLI uses the existing PM Host bridge.",
        "  Changed Host/Session/generation or stale token refuses before settings persistence.",
        "  UNKNOWN: inspect status without resending. Existing QA scopes cannot be expanded.",
        "  Diagnostic requests require the registered PM, live Host proof and explicit repository permission.",
        "  In akiojin/gwt, generic dispatch cannot submit windows-diagnostic.yml; use actions.diagnostic.request.",
        "  Diagnostic receipt acceptance is separate from case PASS, cleanup and Ready verification.",
        "",
    ]
    .join("\n")
}

fn format_board_help() -> String {
    [
        "board.* — Read/write the coordination Board (SPEC-1974) via JSON envelope.",
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"board.post\",\"params\":{\"kind\":\"status\",\"body\":\"Current state: ...\"}}",
        "  JSON",
        "",
        "Operations:",
        "  board.show                              Print the Board snapshot",
        "  board.post                              Append a Board entry",
        "  board.sync                              Exchange posts with GitHub Discussions now",
        "",
        "Key params:",
        "  kind, body, title, topics, owners, targets, mentions, parent, broadcast",
        "  resolves                                 Blocked entry id(s) this post closes",
        "  discussion                               How a question or disagreement moves on, e.g.",
        "    {\"type\":\"close_question\",\"question_id\":\"...\",\"ending\":\"resolved\",\"evidence\":[\"...\"]}",
        "  conclusion                               State a conclusion, or check another participant's, e.g.",
        "    {\"type\":\"propose\",\"evidence\":[\"...\"],\"open_points\":[\"...\"]}",
        "    {\"type\":\"check\",\"conclusion_id\":\"...\",\"result\":\"agrees\",\"evidence\":[\"...\"]}",
        "  discussion:true, owner                   board.show: questions, disagreements and conclusions",
        "  retry:true                               board.sync: also resend posts given up on",
        "  workspace, all, limit                    board.show filters; latest 20 by default",
        "  all:true removes the default cap; explicit limit always wins (0 is empty).",
        "  Provider retention still applies. Unknown board.show params are rejected.",
        "  Cost: N x serialized entry size + metadata; 20 x 2 KiB is about 40 KiB.",
        "  No fixed byte cap; all:true can return hundreds of KiB or more.",
        "",
        "Note: board.post does not accept purpose/title_summary; update Agent title",
        "      through workspace.update params.purpose.",
        "",
        "Kinds: request, status, next, claim, impact, question, blocked, handoff, decision",
        "",
        "A `blocked` post is an unblock request to the PM and must state 事象 / 原因 /",
        "依頼 / 再開条件 / 待ちの種類 (or Symptom / Cause / Request / Resume /",
        "Waiting for), one per line. 待ちの種類 is one of dependency, decision,",
        "information, environment, conflict or external. The post is",
        "mirrored onto the owning Issue and lands that Issue in scheduler.status",
        "needs_human until a later post names its entry id in params.resolves.",
        "",
    ]
    .join("\n")
}

fn format_hook_help() -> String {
    [
        "gwtd hook — Managed hook transport exception (SPEC-1935).",
        "",
        "Usage: gwtd hook <name> ...",
        "",
        "Hook names:",
        "  event <Event>                      Claude Code and Codex",
        "  provider-event <provider> <Event>  Antigravity, OpenCode, OpenClaw and Hermes",
        "",
        "Hook events:",
        "  PreToolUse, UserPromptSubmit, Stop, SessionStart, and provider-specific names",
        "",
        "Stdin: hooks read provider JSON from stdin; the event name is the only argv field.",
        "",
    ]
    .join("\n")
}

fn format_index_help() -> String {
    [
        "index.* — Manage the local search index via JSON envelope.",
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"index.status\",\"params\":{}}",
        "  JSON",
        "",
        "Operations:",
        "  index.status                            Show index runtime and asset status",
        "  index.rebuild                           Rebuild a specific scope",
        "  index.repair                            Recover the issues index",
        "  index.cancel                            Request cancellation of an issues rebuild",
        "",
        "Key params:",
        "  scope                                   all|issues|specs|memory|discussions|board|files|files-docs",
        "                                          JSON also accepts files_docs",
        "                                          index.repair and index.cancel take issues only",
        "  wait                                    index.repair only. Default false: submit the",
        "                                          job to a detached worker and answer at once",
        "                                          with the collection, the job id and the",
        "                                          index's own repair state. true blocks until",
        "                                          the job settles and reports the result.",
        "",
        "Notes:",
        "  - index.repair always answers; follow a submitted job with index.status.",
        "",
    ]
    .join("\n")
}

fn format_memory_help() -> String {
    [
        "memory.* — Append reusable project memory via JSON envelope.",
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"memory.add\",\"params\":{\"title\":\"...\",\"context\":\"...\",\"learning\":\"...\",\"future_action\":\"...\"}}",
        "  JSON",
        "",
        "Operation:",
        "  memory.add",
        "",
        "Key params:",
        "  date, type, title, context, learning, future_action",
        "",
    ]
    .join("\n")
}

fn format_discussion_help() -> String {
    [
        "discussion.* — Persist/update Git-managed discussion notes via JSON envelope.",
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"discussion.update\",\"params\":{\"title\":\"...\",\"summary\":\"...\",\"next\":\"...\"}}",
        "  JSON",
        "",
        "Operation:",
        "  discussion.update",
        "",
        "Key params:",
        "  date, title, status, topics, related_specs, related_works",
        "  promoted_to, summary, decisions, open_questions, next",
        "",
    ]
    .join("\n")
}

fn format_discuss_help() -> String {
    [
        "discuss.* — gwt-discussion exit operations via JSON envelope.",
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"discuss.resolve\",\"params\":{\"proposal\":\"A\"}}",
        "  JSON",
        "",
        "Operations:",
        "  discuss.resolve | discuss.park | discuss.reject",
        "  discuss.clear_next_question",
        "  discuss.goal_pending | discuss.goal_started",
        "  discuss.goal_failed | discuss.goal_skipped",
        "",
        "Key params:",
        "  proposal, condition, reason",
        "",
    ]
    .join("\n")
}

fn format_plan_help() -> String {
    [
        "plan.* — gwt-plan-spec state operations via JSON envelope.",
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"plan.phase\",\"params\":{\"spec\":1942,\"label\":\"research\"}}",
        "  JSON",
        "",
        "Operations:",
        "  plan.start | plan.phase | plan.complete | plan.abort",
        "",
        "Key params:",
        "  spec, label, reason",
        "",
    ]
    .join("\n")
}

fn format_build_help() -> String {
    [
        "build.* — gwt-execute state operations via JSON envelope.",
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"build.phase\",\"params\":{\"spec\":1942,\"label\":\"green\"}}",
        "  JSON",
        "",
        "Operations:",
        "  build.start | build.phase | build.complete | build.abort",
        "",
        "Key params:",
        "  spec, label, reason",
        "",
    ]
    .join("\n")
}

fn format_execution_help() -> String {
    [
        "execution.* — Execution Control Record settlement via JSON envelope (SPEC-3248 P8a).",
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"execution.status\",\"params\":{}}",
        "  {\"schema_version\":1,\"operation\":\"execution.continue\",\"params\":{\"operation_id\":\"<stable-operation-id>\"}}",
        "  JSON",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"execution.blocked\",\"params\":{\"reason\":\"<blocker>\",\"missing_verification\":\"<what could not run>\"}}",
        "  {\"schema_version\":1,\"operation\":\"execution.reopen\",\"params\":{\"reason\":\"<resolved blocker>\"}}",
        "  JSON",
        "",
        "Operations:",
        "  execution.status | execution.continue | execution.complete | execution.blocked | execution.adopt | execution.repair | execution.reopen | execution.release_prepared | execution.rebind",
        "",
        "Notes:",
        "  After moving a checkout, run execution.rebind there with its former",
        "  absolute path in params.previous_worktree. Stop sessions first.",
        "  Settlement binds to GWT_SESSION_ID; a successful build.complete also",
        "  settles the record for gwt-execute flows. Blocked is not done.",
        "  execution.complete takes params.pr to name the delivered PR when the",
        "  branch has too many PRs to choose from.",
        "  execution.adopt takes over another session's active record with an",
        "  audited params.reason (crash recovery / handoff) only when integrity",
        "  is valid. For an integrity-failed ECR or generation ledger, use",
        "  execution.repair with a non-empty params.reason; it quarantines the",
        "  corrupt bytes and creates fresh authority with an independent audit.",
        "  Do not use execution.blocked for temporary questions or decisions.",
        "  If the same owning session resolves a terminal block, register a",
        "  derived plan with verify.plan params.derive:true, run the full",
        "  post-block matrix through verify.run, then call execution.reopen",
        "  with a non-empty params.reason. Reopen returns to Active; it does",
        "  not claim completion.",
        "  When execution.status reports blocking_prepared_transactions for an",
        "  owner, every launch is refused until they are released. Clear them",
        "  with execution.release_prepared and params.issue or params.spec plus",
        "  a non-empty params.reason; params.operation_id releases exactly one.",
        "",
    ]
    .join("\n")
}

fn format_verify_help() -> String {
    [
        "verify.* — Tool-generated verification records via JSON envelope (SPEC-3248 P8b).",
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"verify.run\",\"params\":{\"commands\":[\"cargo fmt --all -- --check\",\"cargo test -p gwt --all-features\"]}}",
        "  JSON",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"verify.adjudicate\",\"params\":{\"record_id\":\"vrr-...\",\"command\":\"cargo test -p gwt --all-features\",\"board_entry_id\":\"...\"}}",
        "  JSON",
        "",
        "Operations:",
        "  verify.plan | verify.run | verify.status | verify.cancel | verify.adjudicate",
        "  verify.status inspects the latest caller attempt, or params.attempt_id.",
        "  verify.cancel requires params.attempt_id and params.reason; only the",
        "  same session/worktree/execution authority can cancel its own attempt.",
        "  Cancellation retains Interrupted state and clears its reservation immediately.",
        "  verify.lease.status | verify.lease.release",
        "",
        "Notes:",
        "  Register the derived matrix with verify.plan first; a run must cover it.",
        "  gwtd executes each command itself (one plain command per entry, no",
        "  shell operators; leading KEY=value tokens become process environment)",
        "  and records session/owner/worktree-fingerprint-bound",
        "  evidence. execution.complete and non-adjudicated Ready PR handoffs",
        "  require a fresh, all-passing record. verify.adjudicate attaches one",
        "  exact Board decision to one exact failing command for pr.ready only;",
        "  raw completion and obligation evidence remains failing.",
        "  The referenced kind=decision Board body must contain these exact",
        "  non-empty lines:",
        "    Verification record: <id>",
        "    Failing command: <command>",
        "    Reason: <reason>",
        "",
        "  verify.run takes and gives back its own place among the heavy checks",
        "  of this machine. Run builds, tests and lint of your own directly;",
        "  there is no lease to take first.",
        "  verify.lease.status shows who holds a place (holder_kind:",
        "  verification | index | other) and how long it is expected to take",
        "  (estimated_remaining_ms).",
        "  verify.lease.release with params.lease_id asks a holder of the same",
        "  project to end.",
        "",
    ]
    .join("
")
}

fn format_register_help() -> String {
    [
        "register.* — gwt-register-issue state operations via JSON envelope.",
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"register.phase\",\"params\":{\"spec\":2784,\"label\":\"roundtrip\"}}",
        "  JSON",
        "",
        "Operations:",
        "  register.start | register.phase | register.complete | register.abort",
        "",
        "Key params:",
        "  spec, label, reason",
        "",
    ]
    .join("\n")
}

fn format_provider_help() -> String {
    [
        "provider.* — Free provider resets; never purchase credits or enable paid usage.",
        "",
        "Operations:",
        "  provider.reset.proposals  Read holds and propose checking a free Codex reset",
        "                            or switching away from a held Claude provider.",
        "    min_reset_wait_secs     Optional wait threshold (default: 86400 seconds).",
        "  provider.reset            Verify a free Codex credit, ask through an OS dialog,",
        "                            redeem once and release the hold only after recovery.",
        "    provider, window_id     Required. Use the exact id returned by pane.list.",
        "",
        "The native decision is mandatory even in autonomous mode. JSON approval flags",
        "and saved approvals are not accepted. Cancel is the default. Only Host windows",
        "using a directly installed Codex and its default provider are supported.",
        "The target Session must contain launch-time authentication root/source proof.",
        "The prompt shows that root; the helper uses it. Relaunch legacy windows.",
        "Claude extra usage is paid and is never executed by gwt; switch providers instead.",
        "Audit: ~/.gwt/provider-resets/<request_id>.jsonl (not an approval token).",
        "",
    ]
    .join("\n")
}

fn format_pm_help() -> String {
    [
        "pm.* — PM agent diagnostics and control via JSON envelope (SPEC-3431).",
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"pm.status\",\"params\":{}}",
        "  JSON",
        "",
        "Operations:",
        "  pm.message.send Deliver text to an authorized live agent pane in this project.",
        "               PM principal only. Params: id, text (operation_id to replay a delivery).",
        "               Use it instead of pane.send, which is self-only.",
        "               issue=<number> instead of id reaches the agent at work on that Issue,",
        "               or is kept for its next one and handed over once. It starts nobody.",
        "               reply_required=true asks the agent to answer within 15 minutes;",
        "               reply_timeout_seconds (60..86400) sets another limit.",
        "               replaces=<operation_id> withdraws that undelivered message first.",
        "  pm.message.read Read sent messages: delivery, reply, overdue (read-only).",
        "               Params: operation_id for one, or state (all, undelivered, awaiting_reply,",
        "               overdue) and limit (1..100; default 20). Newest first.",
        "  pm.message.reply Answer a PM message. Only the agent it was sent to.",
        "               Required: operation_id, outcome (accepted, refused, completed).",
        "               refused needs reason. A missing reply blocks nothing.",
        "  pm.message.cancel Withdraw a message its agent has not taken up (registered PM).",
        "               Required: operation_id, reason. A delivered message is refused.",
        "  pm.peer.send Send request/reply/notice to another live project's PM.",
        "               Requires this project's registered PM. Params: project (absolute path),",
        "               kind, text, reply_to (required for reply), timeout_seconds (1..86400; default 900).",
        "               Unavailable peers return status=unavailable; Reports retain the attempt.",
        "               Unread messages reach the peer's next prompt; a successful reply acknowledges.",
        "  pm.agent.add Register one member in the shared Agent roster.",
        "               Required: name (unique display name), agent_id (coding tool).",
        "               The current project's registered PM receives the new member and its ID.",
        "               Use scheduler.profiles.set to select the member for Issues launches.",
        "  pm.plan.status Read the stored typed planning snapshot (read-only, ownerless-safe).",
        "                 Params must be empty; no derived health or WIP projections.",
        "                 progress counts the Issues of each milestone, and of each goal and",
        "                 link that names a theme, and says when a milestone is late.",
        "                 waiting lists the queued Issues that wait, the longest first, with",
        "                 the reasons, their beginnings and the limits they have passed.",
        "                 Returns the 5 newest change receipts; older_audit_receipts says whether more exist.",
        "  pm.plan.receipts Read the receipts of past planning changes, newest first (read-only).",
        "                 Params: limit (1..200; default 50), before_revision (next_before_revision of a page).",
        "  pm.plan.apply Create, replace or delete one typed planning record (registered PM only).",
        "                Required: action {kind, value}, expected_revision, reason, idempotency_key.",
        "                kind: goal|milestone|risk|decision|policy|recurring|link; link uses RoadmapItem.",
        "                goal, link and milestone take theme=<Issue number of a theme>.",
        "                kind=delete takes value {kind, id}; a record that a link still references is refused.",
        "                reason and idempotency_key must be nonempty. Exact retries return the receipt.",
        "                No project_root, path, or actor override; the current PM supplies authority.",
        "  pm.status    Report the per-project PM registration, auto-start setting,",
        "               a stale hint from the durable session store, and every PM",
        "               registration in this repository including other project",
        "               stores, plus current_status and status_history",
        "               (read-only, ownerless-safe).",
        "  pm.round     Read everything one supervision round looks at, in one call (registered PM only):",
        "               project_manager, scheduler, agents, board, decisions, errors, concerns, requests and",
        "               pull_requests. The first call of a conversation names all that needs a look; later ones",
        "               name only what differs (changed rows, and gone ones by number), with unchanged and empty parts",
        "               listed by name. could_not_read parts are unknown, not empty. Optional: full.",
        "  pm.status.set Save the PM's current explanation and retain history.",
        "               Requires a registered PM or a direct user CLI call.",
        "               Identical content and Monitor state do not renew it.",
        "  pm.branch_freshness.refresh Fetch origin and record success for the current PM turn.",
        "               Registered PM only. Params must be empty.",
        "  pm.rule.propose Put a rule about what AI may do before the user (registered PM only).",
        "               Required: original (the latest human message), and kind never|ask_first|go_ahead",
        "               with rule (one line in the user's words), or replaces (a rule id) with remove:true.",
        "               Optional: replaces to change a rule, every_project, and stops: the operations that",
        "               the rule's own words name, such as pr.close for \"ask before you close a PR\". gwt",
        "               stops AI at these by itself. Leave stops out of a broad rule, such as one about",
        "               security or cost. The rule holds only after the user's yes on the card.",
        "  pm.turn.record Record what the user wrote in this PM turn, all of it at once (registered PM only).",
        "               gwt adds their words, the answer they read and the saved request. Required: kind",
        "               standing|one_off|question, actions, and theme {decision: create|update|none|declined, ...}",
        "               with the fields of pm.theme.record; and findings ([{what, issue|decision|done,",
        "               waits_for?}], what turned out to be wrong and the work that fixes it), or",
        "               nothing_to_change with the reason. Optional: issue_numbers, supersedes, question,",
        "               request ({title, purpose, completion_conditions, issue_numbers?, children?} for work to",
        "               follow, or {non_task: reason}), status (the fields of pm.status.set), and answer when the",
        "               user read it in no turn of yours. Messages about different things: messages, a list with",
        "               one such decision for each, oldest first. A part that fails is named in left; send the",
        "               same call again.",
        "  pm.planning_task.create Register and queue one task that writes a specification and its plan",
        "               (registered PM only). Required: title, purpose, theme_check {theme, reason?}.",
        "               Optional: materials, constraints, open_questions (lists of lines), position. The",
        "               agent of the task looks for the owning specification, writes the plan and registers",
        "               the tasks that build it under the same theme. The PM orders them and settles this one.",
        "  pm.theme.record Record the current human PM turn's theme decision (registered PM only).",
        "               Required: original (the latest human message), decision create|update|none|declined.",
        "               create: title, summary, done_when? (new gwt-theme Issue). update: number, note (comment).",
        "               none/declined: reason (nothing is written to GitHub). Settles the turn's theme gate.",
        "  pm.theme.list Read the project's themes and the issues under them (read-only).",
        "  pm.theme.link Put an existing Issue under a theme (registered PM only).",
        "               Required: theme, issue. from: the theme it moves out of.",
        "  pm.theme.unlink Take an Issue out from under a theme (registered PM only).",
        "               Required: theme, issue. The Issue itself stays as it is.",
        "  pm.theme.describe Change what a theme is for or done when (registered PM only).",
        "               Required: number. summary, done_when (list of conditions); left out stays as it is.",
        "  pm.theme.finish Close a finished theme (registered PM only).",
        "               Required: number, and met [{condition, evidence}] for every condition of the theme.",
        "  pm.theme.stop Close a theme for now; its waiting Issues leave the queue (registered PM only).",
        "               Required: number.",
        "  pm.theme.restart Open a stopped theme and queue those Issues again (registered PM only).",
        "               Required: number. why: opens a finished theme that is not finished after all.",
        "  pm.stop      Clear a PM registration in this repository and mark its",
        "               Session unrestorable. Only a registered PM of the same",
        "               repository may call it; `session_id` defaults to the",
        "               caller's own registration (Issue #3607).",
        "",
        "Key params:",
        "  project_root (where supported; optional; defaults to the current repository path)",
        "  session_id   (pm.stop; defaults to the calling PM's own Session)",
        "  items        (pm.status.set; 1-3 {kind: working|waiting, text, started_at})",
        "  next_trigger (pm.status.set; required, nonempty)",
        "  user_action  (pm.status.set; optional, nonempty when provided)",
        "  stale_after_minutes (pm.status.set; positive integer, default 15)",
        "",
        "Notes:",
        "  - pm.stop ends PM authority and the resident loop; it does not close",
        "    the pane. Take the session_id from pm.status repository_registrations.",
    ]
    .join("\n")
}

fn format_pane_help() -> String {
    [
        "pane.* — Inspect and control live agent panes via JSON envelope.",
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"pane.read\",\"params\":{\"id\":\"pane-id\",\"lines\":200}}",
        "  JSON",
        "",
        "Operations:",
        "  pane.list | pane.read | pane.close | pane.stop | pane.send",
        "",
        "Key params:",
        "  id, lines, text",
        "",
        "Notes:",
        "  - Intended for gwt-launched agent panes with GWT_PANE_WS_URL set.",
        "  - Managed panes use the authenticated agent listener (loopback on Host; runtime bridge in containers).",
        "  - send is self-only: it targets the pane bound to GWT_SESSION_ID and",
        "    rejects panes owned by other sessions (SPEC-3050).",
        "  - To steer another agent pane, the PM uses pm.message.send.",
        "    Params: id, text (see gwtd --help pm).",
        "",
    ]
    .join("\n")
}

/// User-facing top-level verbs eligible for did-you-mean suggestions. Keep in
/// sync with `print_help`; `suggestion_verbs_are_all_dispatchable` asserts
/// every entry is accepted by `gwt::cli::should_dispatch_cli`.
const SUGGESTION_VERBS: &[&str] = &[
    "issue",
    "pr",
    "actions",
    "board",
    "hook",
    "index",
    "search",
    "memory",
    "lessons",
    "discuss",
    "discussion",
    "plan",
    "build",
    "register",
    "pane",
    "workspace",
    "update",
    "daemon",
];

/// SPEC-1942 FR-109: render the stderr message for an unknown top-level verb.
fn unknown_command_message(unknown: &str) -> String {
    let mut message = format!("gwtd: unknown command '{unknown}'\n");
    if let Some(suggestion) = did_you_mean(unknown) {
        message.push_str(&format!("did you mean '{suggestion}'?\n"));
    }
    message.push('\n');
    message.push_str("Usage: gwtd < stdin-json-envelope\n");
    message.push_str("Run 'gwtd --help' for the full command list.\n");
    message
}

/// Suggest the closest known verb for a mistyped one (edit distance <= 2).
fn did_you_mean(input: &str) -> Option<&'static str> {
    if input.chars().count() < 3 {
        return None;
    }
    SUGGESTION_VERBS
        .iter()
        .map(|verb| (levenshtein(input, verb), *verb))
        .filter(|(distance, _)| *distance <= 2)
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, verb)| verb)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let substitution = previous[j] + usize::from(ca != cb);
            current[j + 1] = substitution.min(previous[j + 1] + 1).min(current[j] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

fn format_search_help() -> String {
    [
        "search — Semantic search over SPECs, Issues, files, board, and memory via JSON envelope.",
        "",
        "Usage:",
        "  gwtd <<'JSON'",
        "  {\"schema_version\":1,\"operation\":\"search\",\"params\":{\"query\":\"agent title\",\"scopes\":[\"specs\",\"files\"],\"n_results\":8}}",
        "  JSON",
        "",
        "Operation:",
        "  search",
        "",
        "Key params:",
        "  query, scopes, match_mode, n_results",
        "  scopes                                  specs, issues, files, files_docs, memory, board, discussions",
        "",
        "Notes:",
        "  - Missing indexes are built automatically on first search (auto-build).",
        "  - Run from inside the target project; the repo is resolved from cwd.",
        "",
    ]
    .join("\n")
}

fn format_update_help() -> String {
    [
        "gwtd update — Application-owned updater.",
        "",
        "The updater replaces or exits the current process and is not used by LLM JSON envelope workflows.",
        "",
    ]
    .join("\n")
}

fn run_json_envelope_cli(argv: &[String]) -> i32 {
    let prog = argv
        .first()
        .and_then(|raw| std::path::Path::new(raw).file_stem())
        .and_then(|stem| stem.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("gwt");
    let mut input = String::new();
    if let Err(error) = std::io::Read::read_to_string(&mut std::io::stdin(), &mut input) {
        eprintln!("{prog}: failed to read JSON envelope: {error}");
        return 1;
    }
    #[cfg(windows)]
    if let Some(code) = windows_verification_recovery::forward_if_needed(&input) {
        return code;
    }
    dispatch_json_envelope(prog, &input)
}

fn dispatch_json_envelope(prog: &str, input: &str) -> i32 {
    let repo_path = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut env = json_envelope_env(repo_path, input);
    gwt::cli::dispatch_json_input(&mut env, prog, input)
}

fn json_envelope_env(repo_path: PathBuf, input: &str) -> gwt::cli::DefaultCliEnv {
    let env = caller_env(repo_path, input);
    // An explicit project owns the whole operation, its GitHub part included.
    let named = serde_json::from_str::<serde_json::Value>(input)
        .ok()
        .and_then(|envelope| {
            let root = envelope
                .get("params")?
                .get("project_root")?
                .as_str()?
                .trim();
            (!root.is_empty()).then(|| PathBuf::from(root))
        });
    match named {
        Some(project_root) => env.for_named_project(&project_root),
        None => env,
    }
}

fn caller_env(repo_path: PathBuf, input: &str) -> gwt::cli::DefaultCliEnv {
    // Local search needs only the resolved worktree. The canonical dispatcher
    // still validates the full envelope and preserves its governance path.
    if serde_json::from_str::<serde_json::Value>(input).is_ok_and(|envelope| {
        envelope
            .get("operation")
            .and_then(serde_json::Value::as_str)
            == Some("search")
    }) {
        return gwt::cli::DefaultCliEnv::new_for_hooks_at(repo_path);
    }
    if let Some((owner, repo)) = resolve_repo_coordinates(&repo_path) {
        return gwt::cli::DefaultCliEnv::new(&owner, &repo, repo_path);
    }

    gwt::cli::DefaultCliEnv::new_for_hooks()
}

fn is_allowed_argv_exception(argv: &[String]) -> bool {
    matches!(argv.get(1).map(String::as_str), Some("__internal"))
        || matches!(
            (
                argv.get(1).map(String::as_str),
                argv.get(2).map(String::as_str),
                argv.get(3),
                argv.get(4),
            ),
            (Some("hook"), Some("event"), Some(_), None)
        )
        || matches!(
            (
                argv.get(1).map(String::as_str),
                argv.get(2).map(String::as_str),
                argv.get(3),
                argv.get(4),
                argv.get(5),
            ),
            (Some("hook"), Some("provider-event"), Some(_), Some(_), None)
        )
}

fn json_only_argv_message(argv: &[String]) -> String {
    let verb = argv.get(1).map(String::as_str).unwrap_or("");
    if verb == "hook" && argv.len() == 2 {
        return format_hook_help();
    }
    let mut message = String::new();
    if verb.is_empty() {
        message.push_str("gwtd expects a stdin JSON envelope.\n");
    } else if gwt::cli::should_dispatch_cli(argv) {
        message.push_str(&format!(
            "gwtd {verb}: legacy argv invocation is disabled; use stdin JSON envelope.\n"
        ));
    } else {
        message.push_str(&unknown_command_message(verb));
        return message;
    }
    message.push_str("Usage: gwtd < stdin JSON envelope\n");
    message.push_str(
        "Example: {\"schema_version\":1,\"operation\":\"workspace.update\",\"params\":{\"purpose\":\"<work purpose>\",\"current_focus\":\"<focus>\"}}\n",
    );
    message.push_str("Hook transport exceptions: gwtd hook event <Event>\n");
    message
}

fn resolve_repo_coordinates(repo_path: &std::path::Path) -> Option<(String, String)> {
    // Issue #2054: scan every remote (not just `origin`) and honour
    // `GWT_GITHUB_REPO` / `GWT_REMOTE` overrides so multi-remote repos
    // (local mirror + GitHub under a non-origin name) can still resolve.
    if let Some(slug) = gwt_core::env::var("GWT_GITHUB_REPO")
        .ok()
        .filter(|v| !v.is_empty())
    {
        if let Some(parsed) = parse_owner_repo(slug.trim_end_matches(".git")) {
            return Some(parsed);
        }
    }

    let remotes = load_remote_pairs(repo_path);

    if let Some(name) = gwt_core::env::var("GWT_REMOTE")
        .ok()
        .filter(|v| !v.is_empty())
    {
        if let Some((_, url)) = remotes.iter().find(|(remote_name, _)| remote_name == &name) {
            if let Some(parsed) = parse_github_remote_url(url) {
                return Some(parsed);
            }
        }
    }

    if let Some((_, url)) = remotes.iter().find(|(name, _)| name == "origin") {
        if let Some(parsed) = parse_github_remote_url(url) {
            return Some(parsed);
        }
    }

    remotes
        .iter()
        .find_map(|(_, url)| parse_github_remote_url(url))
}

fn load_remote_pairs(repo_path: &std::path::Path) -> Vec<(String, String)> {
    let Ok(output) = gwt_core::process::hidden_command("git")
        .args(["remote", "-v"])
        .current_dir(repo_path)
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(name) = parts.next() else { continue };
        let Some(url) = parts.next() else { continue };
        if !seen.insert(name.to_string()) {
            continue;
        }
        out.push((name.to_string(), url.to_string()));
    }
    out
}

fn parse_github_remote_url(url: &str) -> Option<(String, String)> {
    gwt::scheduler_worker::parse_github_remote_url(url)
}

fn parse_owner_repo(value: &str) -> Option<(String, String)> {
    let mut parts = value.split('/');
    let owner = parts.next()?.trim();
    let repo = parts.next()?.trim();
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some((owner.to_string(), repo.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_remotes_are_read_in_every_https_and_ssh_form() {
        for url in [
            "https://github.com/owner/repo.git",
            "http://github.com/owner/repo/",
            "git@github.com:owner/repo.git",
            "ssh://git@github.com/owner/repo.git",
        ] {
            assert_eq!(
                parse_github_remote_url(url),
                Some(("owner".to_string(), "repo".to_string())),
                "{url}"
            );
        }
        assert_eq!(
            parse_github_remote_url("ssh://git@example.com/owner/repo.git"),
            None
        );
    }

    #[test]
    fn search_json_uses_local_env_without_eager_repository_cache_resolution() {
        use gwt::cli::CliEnv;
        use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};

        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _repo = ScopedEnvOverride::set("GWT_GITHUB_REPO", "fixture/local-search");
        let _session =
            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "bound-search-session");
        let project = tempfile::tempdir().unwrap();
        let env = json_envelope_env(
            project.path().to_path_buf(),
            r#"{"schema_version":1,"operation":"search","params":{"query":"admission"}}"#,
        );

        assert_eq!(env.repo_path(), project.path());
        assert_eq!(
            env.cache_root(),
            gwt::issue_cache::detached_issue_cache_root(),
            "local search must not resolve the repository Issue cache before dispatch"
        );
    }

    /// Issue #5909.
    #[test]
    fn an_explicit_project_chooses_the_github_repository() {
        use gwt::cli::CliEnv;
        use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};

        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _repo = ScopedEnvOverride::set("GWT_GITHUB_REPO", "fixture/caller");
        let caller = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        for (dir, remote) in [(&caller, "caller"), (&other, "other")] {
            let remote = format!("https://github.com/fixture/{remote}.git");
            for args in [
                vec!["init"],
                vec!["remote", "add", "origin", remote.as_str()],
            ] {
                assert!(gwt_core::process::hidden_command("git")
                    .args(args)
                    .current_dir(dir.path())
                    .output()
                    .unwrap()
                    .status
                    .success());
            }
        }
        let repository = |params: serde_json::Value| {
            let input = serde_json::json!({
                "schema_version": 1,
                "operation": "scheduler.queue.push",
                "params": params,
            });
            json_envelope_env(caller.path().to_path_buf(), &input.to_string())
                .client_repository()
                .map(|(owner, repo)| format!("{owner}/{repo}"))
        };
        let own = Some("fixture/caller".to_string());
        assert_eq!(repository(serde_json::json!({"numbers": [1]})), own);
        for root in [serde_json::json!(caller.path()), serde_json::json!(" ")] {
            assert_eq!(repository(serde_json::json!({"project_root": root})), own);
        }
        assert_eq!(
            repository(serde_json::json!({"project_root": other.path()})),
            Some("fixture/other".to_string())
        );
    }

    #[test]
    fn pm_runtime_remote_discovery_uses_explicit_project_directory() {
        use gwt::cli::CliEnv;
        use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};

        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _repo = ScopedEnvOverride::unset("GWT_GITHUB_REPO");
        let _remote = ScopedEnvOverride::unset("GWT_REMOTE");
        let project = tempfile::tempdir().unwrap();
        assert!(gwt_core::process::hidden_command("git")
            .arg("init")
            .arg(project.path())
            .output()
            .unwrap()
            .status
            .success());
        assert!(gwt_core::process::hidden_command("git")
            .args([
                "remote",
                "add",
                "origin",
                "https://github.com/fixture/pm-runtime.git"
            ])
            .current_dir(project.path())
            .output()
            .unwrap()
            .status
            .success());
        assert_eq!(
            load_remote_pairs(project.path()),
            vec![(
                "origin".into(),
                "https://github.com/fixture/pm-runtime.git".into()
            )]
        );
        for input in [
            r#"{"schema_version":1,"operation":"issue.view","params":{"number":42}}"#,
            "{",
        ] {
            let env = json_envelope_env(project.path().to_path_buf(), input);
            assert_eq!(env.repo_path(), project.path());
            assert_eq!(
                env.cache_root(),
                gwt::issue_cache::issue_cache_root_for_repo_path(project.path()).unwrap(),
                "non-search and malformed envelopes retain repository initialization"
            );
        }
    }

    #[test]
    fn did_you_mean_suggests_search_for_typo() {
        // The motivating misuse: `gwtd serach`-style typos and invented verbs
        // must point at the real `search` family (SPEC-1942 FR-109).
        assert_eq!(did_you_mean("serach"), Some("search"));
        assert_eq!(did_you_mean("baord"), Some("board"));
    }

    #[test]
    fn issue_3789_pr_help_documents_targeted_and_bulk_replies() {
        let help = family_help("pr").expect("pr family help");
        for expected in [
            "thread_id",
            "omitted",
            "all unresolved",
            "plain text",
            "JSON array",
        ] {
            assert!(help.contains(expected), "missing {expected}: {help}");
        }
    }

    #[test]
    fn release_policy_actions_help_documents_fixed_scope_and_recovery() {
        let help = family_help("actions").unwrap();
        for expected in [
            "actions.diagnostic.request",
            "actions.diagnostic.observe",
            "actions.diagnostic.cancel",
            "actions.diagnostic.policy.status",
            "actions.diagnostic.policy.add",
            "actions.diagnostic.policy.rollback",
            "actions.release_policy.status",
            "actions.release_policy.add",
            "actions.release_policy.rollback",
            "prepare-release.yml",
            "request_id",
            "expected_token",
            "added_by",
            "instruction_id",
            "approval_id",
            "registered PM",
            "stdin JSON",
            "UNKNOWN",
            "without resending",
            "Host bridge",
        ] {
            assert!(help.contains(expected), "missing {expected}: {help}");
        }
    }

    /// Issue #3515 AC-3: `gwtd --help actions` must name the rerun operation
    /// and both of its target params, so an agent blocked on `gh run rerun`
    /// can discover the sanctioned replacement from the help alone.
    #[test]
    fn actions_family_help_documents_rerun() {
        let help = family_help("actions").expect("actions family help");
        for expected in ["actions.rerun", "run_id", "job_id", "failed_only"] {
            assert!(
                help.contains(expected),
                "actions help must mention {expected}, got:\n{help}"
            );
        }
    }

    #[test]
    fn issue_4188_actions_family_help_lists_cancel_and_queued() {
        let help = family_help("actions").expect("actions family help");
        for expected in ["actions.cancel", "actions.queued", "run_id", "age_seconds"] {
            assert!(
                help.contains(expected),
                "actions help must mention {expected}, got:\n{help}"
            );
        }
    }

    /// Whether `help` names `operation` as a whole token, so `pr.review` is
    /// not satisfied by `pr.review_threads`.
    fn help_names_operation(help: &str, operation: &str) -> bool {
        help.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')))
            .any(|token| token.trim_matches('.') == operation)
    }

    /// Issue #7522, generalizing Issue #4465 AC-6'': every canonical operation
    /// that exists must be discoverable from `gwtd --help <family>`, in every
    /// family. The #4465 guard covered only `workspace` and pinned ten
    /// hand-picked names while the family had grown to seventeen; 87 canonical
    /// operations and twelve whole families were unreachable from help. The
    /// expected set is the catalog itself, which
    /// `catalog_covers_every_dispatched_operation` ties to the dispatch
    /// source, so an operation added without a help entry fails here.
    #[test]
    fn every_family_help_lists_every_canonical_operation() {
        let mut unlisted = Vec::new();
        for operation in gwt::cli::operation_catalog::canonical_names() {
            let family = gwt::cli::operation_catalog::family_of(operation);
            let listed =
                family_help(family).is_some_and(|help| help_names_operation(&help, operation));
            if !listed {
                unlisted.push(operation);
            }
        }
        assert!(
            unlisted.is_empty(),
            "{} canonical operation(s) are missing from their family help: {unlisted:?}",
            unlisted.len()
        );
    }

    /// Issue #7522: the reverse direction. The hand-written family text is
    /// kept, so a renamed or removed operation could survive in it and send a
    /// caller to a name that no longer dispatches. Every operation-shaped
    /// token in a family help must be a catalog spelling, or the prefix of
    /// one (`issue.spec.*`).
    #[test]
    fn family_help_names_only_catalogued_operations() {
        use gwt::cli::operation_catalog::{families, names};
        let families = families();
        let mut stale = Vec::new();
        for family in families.iter().copied().chain(["lessons"]) {
            let help = family_help(family).expect("catalog family help");
            for token in help
                .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')))
                .map(|token| token.trim_matches('.'))
            {
                let Some((head, _)) = token.split_once('.') else {
                    continue;
                };
                let known = names().any(|name| {
                    name == token
                        || name
                            .strip_prefix(token)
                            .is_some_and(|rest| rest.starts_with('.'))
                });
                if families.contains(&head) && !known {
                    stale.push(format!("{family}: {token}"));
                }
            }
        }
        assert!(
            stale.is_empty(),
            "family help names operations the catalog does not dispatch: {stale:?}"
        );
    }

    /// Issue #7522: the global help names every family and the one operation
    /// that enumerates the whole catalog machine-readably.
    #[test]
    fn global_help_lists_every_family_and_the_full_enumeration_route() {
        let help = format_global_help();
        for family in gwt::cli::operation_catalog::families() {
            assert!(
                help.lines()
                    .any(|line| line.starts_with(&format!("  {family} "))),
                "global help must list the {family} family, got:\n{help}"
            );
            assert!(
                FAMILY_SUMMARIES
                    .iter()
                    .any(|(described, _)| *described == family),
                "add a FAMILY_SUMMARIES description for the {family} family"
            );
        }
        assert!(help_names_operation(&help, "pm.capabilities"), "{help}");
    }

    /// Issue #7522: generating the operation list must not turn an unknown
    /// family into a help page; the caller falls back to the global help.
    #[test]
    fn family_help_stays_none_for_an_unknown_family() {
        assert!(family_help("nonexistent").is_none());
        assert!(family_help("lessons").is_some());
    }

    #[test]
    fn did_you_mean_rejects_unrelated_input() {
        assert_eq!(did_you_mean("frobnicate"), None);
        assert_eq!(did_you_mean(""), None);
        assert_eq!(did_you_mean("xy"), None);
    }

    #[test]
    fn unknown_command_message_includes_suggestion_and_help_pointer() {
        let message = unknown_command_message("serach");
        assert!(
            message.contains("unknown command 'serach'"),
            "missing unknown-command line: {message}"
        );
        assert!(
            message.contains("did you mean 'search'"),
            "missing did-you-mean line: {message}"
        );
        assert!(
            message.contains("gwtd --help"),
            "missing help pointer: {message}"
        );
    }

    #[test]
    fn unknown_command_message_without_suggestion_still_points_to_help() {
        let message = unknown_command_message("frobnicate");
        assert!(!message.contains("did you mean"), "unexpected: {message}");
        assert!(
            message.contains("gwtd --help"),
            "missing help pointer: {message}"
        );
        assert!(
            message.contains("Usage: gwtd < stdin-json-envelope"),
            "missing usage line: {message}"
        );
    }

    #[test]
    fn suggestion_verbs_are_all_dispatchable() {
        for verb in SUGGESTION_VERBS {
            assert!(
                gwt::cli::should_dispatch_cli(&["gwtd".to_string(), (*verb).to_string()]),
                "suggestion verb '{verb}' must be accepted by should_dispatch_cli"
            );
        }
    }

    #[test]
    fn format_search_help_documents_json_params() {
        let help = format_search_help();
        for expected in [
            r#""operation":"search""#,
            "query",
            "scopes",
            "files_docs",
            "match_mode",
            "n_results",
        ] {
            assert!(
                help.contains(expected),
                "search help must document JSON param {expected}. help:\n{help}",
            );
        }
    }

    #[test]
    fn family_help_resolves_search() {
        assert!(family_help("search").is_some());
    }

    #[test]
    fn family_help_resolves_errors_and_documents_list() {
        let help = family_help("errors").expect("errors help");
        assert!(help.contains("errors.list"));
        assert!(help.contains("since"));
        assert!(help.contains("errors"));
        assert!(help.contains("current project (default)"));
    }

    #[test]
    fn format_daemon_help_documents_project_root_authority_contract() {
        let help = format_daemon_help();
        for expected in [
            "project_root",
            "project authority instead of caller cwd",
            "existing directory",
            "fail closed",
            "Omitting it preserves cwd resolution",
        ] {
            assert!(
                help.contains(expected),
                "daemon help must document {expected}. help:\n{help}"
            );
        }
    }

    #[test]
    fn format_execution_help_documents_same_session_recovery() {
        let help = format_execution_help();
        for expected in [
            "execution.continue",
            "execution.reopen",
            "params.derive:true",
            "temporary questions",
            "post-block",
            "execution.repair",
            "quarantines",
            "creates fresh authority",
        ] {
            assert!(
                help.contains(expected),
                "execution help must document recovery contract {expected}. help:\n{help}",
            );
        }
        assert!(!help.contains("integrity repair"), "{help}");
        assert!(!help.contains("cannot be repaired in the same"), "{help}");
        assert!(!help.contains("fresh linked-owner launch"), "{help}");
    }

    #[test]
    fn format_verify_help_documents_pr_ready_adjudication_contract() {
        let help = format_verify_help();
        for expected in [
            "verify.adjudicate",
            "pr.ready only",
            "kind=decision",
            "Verification record: <id>",
            "Failing command:",
            "Reason: <reason>",
            "raw completion and obligation evidence remains failing",
        ] {
            assert!(
                help.contains(expected),
                "verify help must document adjudication contract {expected}. help:\n{help}",
            );
        }
    }

    /// The help must not send anyone to an operation that is always refused.
    #[test]
    fn format_verify_help_names_only_the_lease_operations_that_work() {
        let help = format_verify_help();
        for retired in ["acquire", "extend", "hold ", "ttl_minutes"] {
            assert!(!help.contains(retired), "{retired}: {help}");
        }
        assert!(help.contains("verify.lease.status | verify.lease.release"));
    }

    #[test]
    fn format_board_help_documents_mentions_param() {
        let help = format_board_help();
        assert!(
            help.contains("mentions"),
            "board help must document mentions JSON param. help:\n{help}",
        );
    }

    #[test]
    fn format_board_help_documents_post_audience_params() {
        let help = format_board_help();
        for expected in ["targets", "owners", "topics", "parent"] {
            assert!(
                help.contains(expected),
                "board help must document {expected} JSON param. help:\n{help}",
            );
        }
    }

    /// Issue #3655: the escalation contract has to be discoverable from the
    /// tool itself, not only from a skill body an agent may never load.
    #[test]
    fn format_board_help_documents_the_blocked_escalation_contract() {
        let help = format_board_help();
        for expected in [
            "resolves",
            "discussion",
            "事象",
            "原因",
            "依頼",
            "再開条件",
            "待ちの種類",
            "needs_human",
        ] {
            assert!(
                help.contains(expected),
                "board help must document {expected}. help:\n{help}",
            );
        }
    }

    #[test]
    fn format_pm_help_documents_planning_authority_and_request() {
        let help = format_pm_help();
        for expected in [
            "pm.plan.status",
            "pm.plan.apply",
            "pm.plan.receipts",
            "kind=delete",
            "expected_revision",
            "idempotency_key",
            "goal|milestone|risk|decision|policy|recurring|link",
            "registered PM only",
            "No project_root, path, or actor override",
        ] {
            assert!(
                help.contains(expected),
                "PM help must document {expected}: {help}"
            );
        }
    }

    /// Issue #4061: the PM steering route must be discoverable from the PM,
    /// pane, and global help, with its required params.
    #[test]
    fn help_documents_pm_message_send_with_params() {
        for (page, help) in [("pm", format_pm_help()), ("pane", format_pane_help())] {
            assert!(
                help.contains("pm.message.send") && help.contains("Params: id, text"),
                "{page} help must document pm.message.send and its params: {help}"
            );
        }
        let global = format_global_help();
        assert!(
            global.contains("pm.message.send"),
            "global help must mention pm.message.send: {global}"
        );
    }

    #[test]
    fn scheduler_help_documents_its_queue_operations() {
        let help = format_scheduler_help();
        for expected in [
            "scheduler.status",
            "scheduler.priority.move",
            "scheduler.priority.set",
            "scheduler.config.set",
            // SPEC #3914 FR-011: the launch candidate pool.
            "scheduler.profiles",
            "scheduler.profiles.set",
            "scheduler.timing",
            "scheduler.tools",
            "scheduler.merges",
            "scheduler.launch_now",
            "scheduler.stop",
            "scheduler.failover",
            // Issue #3645 / #3628: the only recovery for a row with no live
            // launch. If it is not discoverable here, the operator falls back
            // to hand-editing the state file, which is the bug.
            "scheduler.requeue",
            // Issue #4084: the manual half of idle-window release.
            "scheduler.release_idle",
            // Issue #3844: the only way a waiting agent can tell the monitor it
            // is waiting rather than stuck.
            "scheduler.wait",
            // Issue #4286: the only way the PM can void a wait whose condition
            // its ruling removed, short of waiting out the 3h cap.
            "scheduler.wait.invalidate",
            // Issue #3923: the only release for a provider-wide quota hold.
            "scheduler.quota_hold.list",
            "scheduler.quota_hold.clear",
            // Issue #3883 AC-6: the only recovery for launches that are still
            // running but no longer tracked. Undiscoverable here means the
            // operator hand-edits the state file, which is the bug.
            "scheduler.reconcile",
            // Issue #3923 AC-5: the PM's CLI route off a held provider.
            "launch_agent",
            "project_root",
            "enabled=false",
            "autonomous_mode=false",
            "enabled=true",
            "autonomous_mode=true",
            "Only the screen or this project's registered",
            "only a person turns on again",
        ] {
            assert!(
                help.contains(expected),
                "scheduler help must document {expected}. help:\n{help}"
            );
        }
    }
}
