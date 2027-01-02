//! Issue SPEC command model used by JSON envelope operations (SPEC-1942 SC-027 split).
//!
//! Hosts argv `parse` and dispatch `run` for the SPEC subcommand surface
//! plus the family `tests` block. Structured JSON model and render / merge
//! helpers live in [`structured`].

mod structured;

use gwt_github::{
    client::ApiError, spec_validate, Cache, IssueClient, IssueNumber, SectionName, SpecListFilter,
    SpecOps, SpecOpsError,
};

use crate::cli::{CliEnv, CliParseError, ClientRef, IssueCommand};

use std::collections::BTreeMap;

#[cfg(test)]
use structured::{
    build_user_story_statement, normalize_priority, normalize_user_story_title,
    render_background_section, render_bullet_section, render_numbered_requirement_section,
    split_structured_spec, strip_list_marker, strip_requirement_label, StructuredSpecInput,
    StructuredUserStory, TextBlock,
};
use structured::{
    extract_document_title, merge_structured_spec, normalize_spec_heading_from_title,
    parse_structured_spec_json, read_cli_input, render_structured_spec,
};

const SPEC_SECTION_NAME: &str = "spec";
const SPEC_CREATE_HELP: &str = r#"gwtd stdin JSON envelope operation: issue.spec.create

Structured SPEC input is owned by gwt-github (spec_structured). Use this help
output as the single source of truth for the `params.spec` JSON shape and the
generated Markdown format.

Input JSON schema:
{
  "background": ["paragraph 1", "paragraph 2"],
  "user_stories": [
    {
      "title": "Short user story title",
      "priority": "P0",
      "status": "IMPLEMENTED",
      "statement": "As a user, I want ..., so that ...",
      "acceptance_scenarios": [
        "Given ..., when ..., then ..."
      ]
    }
  ],
  "edge_cases": ["Edge case text"],
  "functional_requirements": ["Requirement text"],
  "non_functional_requirements": ["Constraint text"],
  "success_criteria": ["Observable outcome text"]
}

Field notes:
- "background": string or array of paragraphs.
- "user_stories[].title": stored as `### US-<n>: <title> (P*)`.
- "user_stories[].priority": `P0`, `P1`, `P2`, or a bare digit.
- "user_stories[].statement": preferred full sentence form. You can also
  provide `as_a`, `i_want`, and `so_that`.
- "functional_requirements": rendered as `FR-001`, `FR-002`, ...
- "non_functional_requirements": rendered as `NFR-001`, `NFR-002`, ...
- "success_criteria": rendered as `SC-001`, `SC-002`, ...

Examples:
"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"issue.spec.create","params":{"title":"SPEC: Launch agents from GUI","spec":{"background":["..."],"user_stories":[],"functional_requirements":[],"success_criteria":[]}}}
JSON

"$GWT_BIN" <<'JSON'
{"schema_version":1,"operation":"issue.spec.edit","params":{"number":1942,"section":"spec","spec":{"background":["..."],"user_stories":[],"functional_requirements":[],"success_criteria":[]},"replace":true}}
JSON
"#;

pub(super) fn parse(args: &[&String]) -> Result<IssueCommand, CliParseError> {
    if args.is_empty() {
        return Err(CliParseError::Usage);
    }
    let head = args[0].as_str();
    if head == "list" {
        let mut state: Option<String> = None;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--state" => {
                    i += 1;
                    if i >= args.len() {
                        return Err(CliParseError::MissingFlag("--state"));
                    }
                    state = Some(args[i].clone());
                }
                other => return Err(CliParseError::UnknownSubcommand(other.to_string())),
            }
            i += 1;
        }
        return Ok(IssueCommand::SpecList { state });
    }
    if head == "audit" {
        let mut state: Option<String> = None;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--state" => {
                    i += 1;
                    if i >= args.len() {
                        return Err(CliParseError::MissingFlag("--state"));
                    }
                    state = Some(args[i].clone());
                }
                other => return Err(CliParseError::UnknownSubcommand(other.to_string())),
            }
            i += 1;
        }
        return Ok(IssueCommand::SpecAudit { state });
    }
    if head == "create" {
        let mut title: Option<String> = None;
        let mut file: Option<String> = None;
        let mut labels: Vec<String> = Vec::new();
        let mut json = false;
        let mut help = false;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--help" => help = true,
                "--json" => json = true,
                "--title" => {
                    i += 1;
                    if i >= args.len() {
                        return Err(CliParseError::MissingFlag("--title"));
                    }
                    title = Some(args[i].clone());
                }
                "-f" | "--file" => {
                    i += 1;
                    if i >= args.len() {
                        return Err(CliParseError::MissingFlag("-f"));
                    }
                    file = Some(args[i].clone());
                }
                "--label" => {
                    i += 1;
                    if i >= args.len() {
                        return Err(CliParseError::MissingFlag("--label"));
                    }
                    labels.push(args[i].clone());
                }
                other => return Err(CliParseError::UnknownSubcommand(other.to_string())),
            }
            i += 1;
        }
        if help {
            return Ok(IssueCommand::SpecCreateHelp);
        }
        if json {
            return Ok(IssueCommand::SpecCreateJson {
                title: title.ok_or(CliParseError::MissingFlag("--title"))?,
                file,
                labels,
            });
        }
        return Ok(IssueCommand::SpecCreate {
            title: title.ok_or(CliParseError::MissingFlag("--title"))?,
            file: file.ok_or(CliParseError::MissingFlag("-f"))?,
            labels,
        });
    }
    if head == "pull" {
        let mut all = false;
        let mut numbers: Vec<u64> = Vec::new();
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--all" => all = true,
                other => {
                    let number = other
                        .parse()
                        .map_err(|_| CliParseError::InvalidNumber(other.to_string()))?;
                    numbers.push(number);
                }
            }
            i += 1;
        }
        return Ok(IssueCommand::SpecPull { all, numbers });
    }
    if head == "repair" {
        if args.len() < 2 {
            return Err(CliParseError::Usage);
        }
        let number = args[1]
            .parse()
            .map_err(|_| CliParseError::InvalidNumber(args[1].clone()))?;
        return Ok(IssueCommand::SpecRepair {
            number,
            archive_comments: Vec::new(),
            wrap_body: false,
        });
    }

    let number = head
        .parse()
        .map_err(|_| CliParseError::InvalidNumber(head.to_string()))?;
    let mut section: Option<String> = None;
    let mut edit_section: Option<String> = None;
    let mut rename_title: Option<String> = None;
    let mut expected_sha256: Option<String> = None;
    let mut file: Option<String> = None;
    let mut json = false;
    let mut replace = false;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--section" => {
                i += 1;
                if i >= args.len() {
                    return Err(CliParseError::MissingFlag("--section"));
                }
                section = Some(args[i].clone());
            }
            "--edit" => {
                i += 1;
                if i >= args.len() {
                    return Err(CliParseError::MissingFlag("--edit"));
                }
                edit_section = Some(args[i].clone());
            }
            "--rename" => {
                i += 1;
                if i >= args.len() {
                    return Err(CliParseError::MissingFlag("--rename"));
                }
                rename_title = Some(args[i].clone());
            }
            "--expected-sha256" => {
                i += 1;
                if i >= args.len() {
                    return Err(CliParseError::MissingFlag("--expected-sha256"));
                }
                expected_sha256 = Some(args[i].clone());
            }
            "--json" => json = true,
            "--replace" => replace = true,
            "-f" | "--file" => {
                i += 1;
                if i >= args.len() {
                    return Err(CliParseError::MissingFlag("-f"));
                }
                file = Some(args[i].clone());
            }
            other => return Err(CliParseError::UnknownSubcommand(other.to_string())),
        }
        i += 1;
    }
    if rename_title.is_some() && (section.is_some() || edit_section.is_some() || json || replace) {
        return Err(CliParseError::Usage);
    }
    if let Some(title) = rename_title {
        return Ok(IssueCommand::SpecRename { number, title });
    }
    if let Some(section) = edit_section {
        if json {
            return Ok(IssueCommand::SpecEditSectionJson {
                number,
                section,
                file,
                replace,
                expected_sha256,
            });
        }
        return Ok(IssueCommand::SpecEditSection {
            number,
            section,
            file: file.ok_or(CliParseError::MissingFlag("-f"))?,
            expected_sha256,
        });
    }
    if json || replace {
        return Err(CliParseError::Usage);
    }
    if let Some(section) = section {
        return Ok(IssueCommand::SpecReadSection { number, section });
    }
    Ok(IssueCommand::SpecReadAll { number })
}

#[cfg(test)]
pub(super) fn run<E: CliEnv>(
    env: &mut E,
    cmd: IssueCommand,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    run_with_data(env, cmd, out, &mut None)
}

pub(super) fn run_with_data<E: CliEnv>(
    env: &mut E,
    cmd: IssueCommand,
    out: &mut String,
    data: &mut Option<serde_json::Value>,
) -> Result<i32, SpecOpsError> {
    let code = match cmd {
        IssueCommand::SpecReadAll { number } => {
            let cache = Cache::new(env.cache_root());
            let ops = SpecOps::new(
                ClientRef {
                    inner: env.client(),
                },
                cache,
            );
            let section_names = [
                "spec",
                "tasks",
                "plan",
                "research",
                "data-model",
                "quickstart",
                "tdd",
            ];
            for name in section_names {
                match ops.read_section(IssueNumber(number), &SectionName(name.to_string())) {
                    Ok(content) => out.push_str(&format!("=== {name} ===\n{content}\n")),
                    Err(SpecOpsError::SectionNotFound(_)) => {}
                    Err(err) => return Err(err),
                }
            }
            0
        }
        IssueCommand::SpecReadSection { number, section } => {
            let cache = Cache::new(env.cache_root());
            let ops = SpecOps::new(
                ClientRef {
                    inner: env.client(),
                },
                cache,
            );
            let content = ops.read_section(IssueNumber(number), &SectionName(section.clone()))?;
            *data = Some(serde_json::json!({
                "number": number,
                "section": section,
                "sha256": gwt_github::section_sha256(&content),
            }));
            out.push_str(&format!("{content}\n"));
            0
        }
        IssueCommand::SpecEditSection {
            number,
            section,
            file,
            expected_sha256,
        } => {
            let content = read_cli_input(env, Some(file.as_str()))?;
            write_spec_section(
                env,
                out,
                number,
                section,
                content,
                expected_sha256.as_deref(),
            )?
        }
        IssueCommand::SpecEditSectionBody {
            number,
            section,
            body,
            expected_sha256,
        } => write_spec_section(env, out, number, section, body, expected_sha256.as_deref())?,
        IssueCommand::SpecEditSectionJsonBody {
            number,
            section,
            body,
            replace,
            expected_sha256,
        } => {
            if section != SPEC_SECTION_NAME {
                return Err(SpecOpsError::from(ApiError::Unexpected(format!(
                    "structured JSON edit only supports section '{SPEC_SECTION_NAME}'"
                ))));
            }
            write_structured_spec_section(
                env,
                out,
                number,
                section,
                &body,
                replace,
                expected_sha256.as_deref(),
            )?
        }
        IssueCommand::SpecEditSectionJson {
            number,
            section,
            file,
            replace,
            expected_sha256,
        } => {
            if section != SPEC_SECTION_NAME {
                return Err(SpecOpsError::from(ApiError::Unexpected(format!(
                    "structured JSON edit only supports section '{SPEC_SECTION_NAME}'"
                ))));
            }
            let raw = read_cli_input(env, file.as_deref())?;
            write_structured_spec_section(
                env,
                out,
                number,
                section,
                &raw,
                replace,
                expected_sha256.as_deref(),
            )?
        }
        IssueCommand::SpecList { state } => {
            let filter = SpecListFilter {
                state: state.as_deref().and_then(|value| match value {
                    "open" => Some(gwt_github::client::IssueState::Open),
                    "closed" => Some(gwt_github::client::IssueState::Closed),
                    _ => None,
                }),
            };
            let list = env.client().list_spec_issues(&filter)?;
            // An empty answer reads like a call that did not work.
            if list.is_empty() {
                out.push_str(&match filter.state {
                    Some(_) => format!("No {} SPEC Issues\n", state.as_deref().unwrap_or_default()),
                    None => "No SPEC Issues\n".to_string(),
                });
            }
            for spec in list {
                let state_marker = match spec.state {
                    gwt_github::client::IssueState::Open => "OPEN",
                    gwt_github::client::IssueState::Closed => "CLOSED",
                };
                out.push_str(&format!(
                    "Issue #{} [{state_marker}] {}\n",
                    spec.number.0, spec.title
                ));
            }
            0
        }
        IssueCommand::SpecAudit { state } => audit_spec_tasks(env, out, state.as_deref())?,
        IssueCommand::SpecCreate {
            title,
            file,
            labels,
        } => {
            let raw = env.read_file(&file).map_err(SpecOpsError::LocalIo)?;
            create_spec_from_markdown(env, out, title, &raw, labels, None)?
        }
        IssueCommand::SpecCreateBody {
            title,
            body,
            labels,
            theme_check,
        } => create_spec_from_markdown(env, out, title, &body, labels, theme_check)?,
        IssueCommand::SpecCreateJsonBody {
            title,
            body,
            labels,
            theme_check,
        } => create_spec_from_structured_json(env, out, title, &body, labels, theme_check)?,
        IssueCommand::SpecCreateJson {
            title,
            file,
            labels,
        } => {
            let raw = read_cli_input(env, file.as_deref())?;
            create_spec_from_structured_json(env, out, title, &raw, labels, None)?
        }
        IssueCommand::SpecCreateHelp => {
            out.push_str(SPEC_CREATE_HELP);
            if !SPEC_CREATE_HELP.ends_with('\n') {
                out.push('\n');
            }
            0
        }
        IssueCommand::SpecPull { all, numbers } => {
            let cache = Cache::new(env.cache_root());
            let ops = SpecOps::new(
                ClientRef {
                    inner: env.client(),
                },
                cache,
            );
            if all {
                let list = env.client().list_spec_issues(&SpecListFilter::default())?;
                let total = list.len();
                let mut failed = Vec::new();
                for summary in list {
                    match ops.read_section(summary.number, &SectionName("spec".to_string())) {
                        // The Issue itself is cached, whatever sections it has.
                        Ok(_) | Err(SpecOpsError::SectionNotFound(_)) => {}
                        Err(error) => failed.push((summary.number, error)),
                    }
                }
                if !failed.is_empty() {
                    out.push_str(&format!(
                        "pulled {} of {total} SPEC issues; these failed:\n",
                        total - failed.len()
                    ));
                    for (number, error) in &failed {
                        out.push_str(&format!("{number}: {error}\n"));
                    }
                    return Ok(1);
                }
                out.push_str("pulled all SPEC issues\n");
            } else if numbers.is_empty() {
                return Err(SpecOpsError::SectionNotFound(
                    "pull requires --all or <n>".into(),
                ));
            } else {
                for number in numbers {
                    ops.read_section(IssueNumber(number), &SectionName("spec".to_string()))?;
                    out.push_str(&format!("pulled Issue #{number}\n"));
                }
            }
            0
        }
        IssueCommand::SpecRepair {
            number,
            archive_comments,
            wrap_body,
        } => {
            let cache = Cache::new(env.cache_root());
            let ops = SpecOps::new(
                ClientRef {
                    inner: env.client(),
                },
                cache,
            );
            let wrapped = if wrap_body {
                Some(ops.wrap_unstructured_body(IssueNumber(number))?)
            } else {
                None
            };
            let repaired = ops.repair_sections(IssueNumber(number))?;
            let archived = ops.archive_orphan_comments(IssueNumber(number), &archive_comments)?;
            if let Some(receipt) = &wrapped {
                out.push_str(&format!(
                    "wrapped the body of Issue #{number} as the spec section ({} bytes, sha256 {}, {}); plan / tasks can now be saved with issue.spec.edit\n",
                    receipt.bytes, receipt.sha256, receipt.location
                ));
            }
            if wrapped.is_none() && repaired.is_empty() && archived.is_empty() {
                out.push_str(&format!(
                    "refreshed cache for Issue #{number}; no artifact needed repair\n"
                ));
            } else if !repaired.is_empty() {
                out.push_str(&format!(
                    "repaired {} artifact(s) for Issue #{number}: {}\n",
                    repaired.len(),
                    repaired.join(", ")
                ));
            }
            if !archived.is_empty() {
                out.push_str(&format!(
                    "archived {} orphan artifact comment(s) for Issue #{number}: {} (payload preserved)\n",
                    archived.len(),
                    archived.join(", ")
                ));
            }
            0
        }
        IssueCommand::SpecLint {
            number,
            sections,
            snapshot,
            directive_epoch,
            phase_slice,
        } => run_spec_lint(
            env,
            out,
            number,
            &sections,
            snapshot,
            directive_epoch,
            phase_slice,
        )?,
        IssueCommand::SpecInspectionComplete { number } => {
            run_spec_inspection_complete(env, out, number)?
        }
        IssueCommand::SpecRename { number, title } => {
            let title = crate::process::public_text(&title).map_err(super::io_as_api_error)?;
            let snapshot = env.client().patch_title(IssueNumber(number), &title)?;
            Cache::new(env.cache_root()).write_snapshot(&snapshot)?;
            out.push_str(&format!(
                "renamed issue #{} to '{}'\n",
                snapshot.number.0, title
            ));
            0
        }
        _ => unreachable!("issue_spec::run called with non-spec command"),
    };
    Ok(code)
}

/// Issue #4146 AC-4: report every SPEC Issue whose `tasks` section carries
/// task rows with no checkbox.
///
/// Those rows used to be invisible to the completion count, so a section could
/// read "10 done / 0 open" with 51 rows untouched and the Issue was closed as
/// complete. Closed Issues are scanned by default because that is where the
/// damage already landed; `--state open` / `--state all` widen the scan.
fn audit_spec_tasks<E: CliEnv>(
    env: &mut E,
    out: &mut String,
    state: Option<&str>,
) -> Result<i32, SpecOpsError> {
    let state = match state.unwrap_or("closed") {
        "closed" => Some(gwt_github::client::IssueState::Closed),
        "open" => Some(gwt_github::client::IssueState::Open),
        "all" => None,
        other => {
            return Err(SpecOpsError::from(ApiError::Unexpected(format!(
                "unknown --state '{other}' (expected open, closed, or all)"
            ))))
        }
    };
    let cache = Cache::new(env.cache_root());
    let ops = SpecOps::new(
        ClientRef {
            inner: env.client(),
        },
        cache,
    );
    let list = env.client().list_spec_issues(&SpecListFilter { state })?;
    let scanned = list.len();
    let tasks = SectionName("tasks".to_string());
    let mut flagged = 0usize;
    let mut without_tasks = 0usize;
    let mut unreadable: Vec<String> = Vec::new();
    for spec in list {
        let content = match ops.read_section(spec.number, &tasks) {
            Ok(content) => content,
            Err(SpecOpsError::SectionNotFound(_)) => {
                without_tasks += 1;
                continue;
            }
            Err(err) => {
                unreadable.push(format!("Issue #{}: {err}", spec.number.0));
                continue;
            }
        };
        let progress = crate::spec_tasks::parse_tasks_progress(&content);
        if progress.untracked == 0 {
            continue;
        }
        flagged += 1;
        let state_marker = match spec.state {
            gwt_github::client::IssueState::Open => "OPEN",
            gwt_github::client::IssueState::Closed => "CLOSED",
        };
        out.push_str(&format!(
            "Issue #{} [{state_marker}] completed={} open={} untracked={} {}\n",
            spec.number.0, progress.completed, progress.open, progress.untracked, spec.title
        ));
    }
    for failure in &unreadable {
        out.push_str(&format!("unreadable {failure}\n"));
    }
    out.push_str(&format!(
        "audit: scanned {scanned}, flagged {flagged}, no tasks section {without_tasks}, unreadable {}\n",
        unreadable.len()
    ));
    Ok(0)
}

/// Sections the lint reads when the caller names none.
const DEFAULT_LINT_SECTIONS: &[&str] = &["spec", "plan", "tasks"];

fn section_sha256(content: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(content.as_bytes()))
}

/// The marker prefix of the Issue body: the SPEC header and the
/// `sections:` index, with the inline artifact blocks stripped off.
fn marker_header(body: &str) -> String {
    match body.find("<!-- artifact:") {
        Some(index) => body[..index].to_string(),
        None => body.to_string(),
    }
}

/// Issue #4541 AC-1..AC-4: run the deterministic lint in front of the
/// inspection, record the result inside the Intake Inspection Snapshot, and
/// seed the Finding Disposition Ledger with the findings so no reviewer
/// budget is spent rediscovering them.
fn run_spec_lint<E: CliEnv>(
    env: &mut E,
    out: &mut String,
    number: u64,
    requested_sections: &[String],
    snapshot: bool,
    directive_epoch: Option<String>,
    phase_slice: Option<String>,
) -> Result<i32, SpecOpsError> {
    use crate::cli::intake_inspection::{FindingDispositionLedger, IntakeInspectionSnapshot};
    use crate::cli::spec_artifact_lint::{lint, ArtifactInput, RoundtripObservation, SectionInput};

    let cache = Cache::new(env.cache_root());
    let ops = SpecOps::new(
        ClientRef {
            inner: env.client(),
        },
        cache,
    );
    // The lint is a pre-gate, so it reads the GitHub entity, not whatever the
    // cache happened to hold.
    ops.refresh_cache(IssueNumber(number))?;

    let index_diagnostics = ops.diagnose(IssueNumber(number))?;
    if !index_diagnostics.is_empty() {
        out.push_str(&format!(
            "lint Issue #{number}: index health check failed\n{index_diagnostics}\n"
        ));
        return Ok(1);
    }

    let names: Vec<String> = if requested_sections.is_empty() {
        DEFAULT_LINT_SECTIONS
            .iter()
            .map(|name| (*name).to_string())
            .collect()
    } else {
        requested_sections.to_vec()
    };

    let mut sections: Vec<SectionInput> = Vec::new();
    for name in &names {
        match ops.read_section(IssueNumber(number), &SectionName(name.clone())) {
            Ok(content) => sections.push(SectionInput {
                name: name.clone(),
                content,
            }),
            Err(SpecOpsError::SectionNotFound(_)) => {}
            Err(err) => return Err(err),
        }
    }
    if sections.is_empty() {
        return Err(SpecOpsError::SectionNotFound(names.join(", ")));
    }

    let header = ops
        .cache()
        .load_entry(IssueNumber(number))
        .map(|entry| marker_header(&entry.snapshot.body));

    // Drift between the last verified write and what is stored now is a
    // roundtrip break, whatever the write receipt said at the time.
    let operability = crate::cli::artifact_operability::load(env.repo_path(), number)
        .ok()
        .flatten();
    let roundtrip = sections
        .iter()
        .filter_map(|section| {
            let record = operability.as_ref()?.sections.get(&section.name)?;
            Some(RoundtripObservation {
                section: section.name.clone(),
                written_sha256: record.sha256.clone(),
                readback_sha256: section_sha256(&section.content),
            })
        })
        .collect();

    let report = lint(
        &ArtifactInput {
            owner_number: number,
            sections: sections.clone(),
            marker_header: header,
            roundtrip,
        },
        gwt_core::timestamp::UtcTimestamp::now(),
    );

    out.push_str(&format!(
        "lint Issue #{number}: {} section(s) scanned, {} finding(s), {} critical{}\n",
        report.sections_scanned.len(),
        report.findings.len(),
        report.critical_count(),
        if report.is_clean() { " — clean" } else { "" }
    ));
    for finding in &report.findings {
        out.push_str(&format!(
            "{} [{}] {} ({}) {}\n",
            finding.id,
            finding.severity.as_str(),
            finding.code.as_str(),
            finding.section,
            finding.message
        ));
    }

    if snapshot {
        let hashes = sections
            .iter()
            .map(|section| (section.name.clone(), section_sha256(&section.content)))
            .collect();
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let captured = IntakeInspectionSnapshot::capture(number, hashes, &report, now)
            .with_context(directive_epoch, phase_slice, Vec::new());
        let ledger = FindingDispositionLedger::seed_from_lint(&report, now);
        match crate::cli::intake_inspection::save(env.repo_path(), &captured, &ledger) {
            Ok(Some((snapshot_path, ledger_path))) => {
                out.push_str(&format!(
                    "snapshot: {}\nledger: {} ({} entry/entries, {} charged to reviewer budget)\n",
                    snapshot_path.display(),
                    ledger_path.display(),
                    ledger.entries.len(),
                    ledger.reviewer_budget_entries().len()
                ));
            }
            Ok(None) => out.push_str(
                "snapshot: not persisted (repo hash unresolvable outside a git worktree)\n",
            ),
            Err(err) => out.push_str(&format!("snapshot: not persisted ({err})\n")),
        }
        out.push('\n');
        out.push_str(&gwt_skills::inspection_guidance::render_reviewer_checklist());
    }

    Ok(i32::from(report.critical_count() > 0))
}

/// Issue #4541 AC-6: completion needs a GitHub-entity readback per section.
/// Evidence is derived here rather than accepted from the caller, so an agent
/// cannot declare completion by asserting it.
fn run_spec_inspection_complete<E: CliEnv>(
    env: &mut E,
    out: &mut String,
    number: u64,
) -> Result<i32, SpecOpsError> {
    use crate::cli::intake_inspection::{
        validate_completion_evidence, CompletionEvidence, FindingDispositionLedger,
        ReadbackEvidence, ReadbackSource, SectionCompletion,
    };

    let Some(snapshot) = crate::cli::intake_inspection::load_snapshot(env.repo_path(), number)
        .map_err(|err| SpecOpsError::from(ApiError::Unexpected(err.to_string())))?
    else {
        out.push_str(&format!(
            "no Intake Inspection Snapshot for Issue #{number}; run issue.spec.lint first\n"
        ));
        return Ok(1);
    };
    let ledger = crate::cli::intake_inspection::load_ledger(env.repo_path(), number)
        .map_err(|err| SpecOpsError::from(ApiError::Unexpected(err.to_string())))?
        .unwrap_or_else(|| FindingDispositionLedger {
            owner_number: number,
            entries: Vec::new(),
            updated_at: snapshot.captured_at,
        });

    let cache = Cache::new(env.cache_root());
    let ops = SpecOps::new(
        ClientRef {
            inner: env.client(),
        },
        cache,
    );
    // Reaching the GitHub entity is what makes this readback rather than a
    // cache re-read; when it fails, the evidence is cache-only and the gate
    // below refuses it instead of quietly settling.
    let source = match ops.refresh_cache(IssueNumber(number)) {
        Ok(()) => ReadbackSource::GitHubEntity,
        Err(err) => {
            out.push_str(&format!(
                "warning: could not reach the GitHub entity for Issue #{number} ({err}); evidence falls back to the local cache\n"
            ));
            ReadbackSource::LocalCache
        }
    };
    let operability = crate::cli::artifact_operability::load(env.repo_path(), number)
        .ok()
        .flatten();
    let observed_at = gwt_core::timestamp::UtcTimestamp::now();

    let mut sections = Vec::new();
    for name in snapshot.section_hashes.keys() {
        // No verified write receipt means the section was written outside the
        // verified path (manual escaping, a user-run script).
        let bypass_path = operability
            .as_ref()
            .is_none_or(|record| !record.sections.contains_key(name));
        let readback = match ops.read_section(IssueNumber(number), &SectionName(name.clone())) {
            Ok(content) => Some(ReadbackEvidence {
                source,
                sha256: section_sha256(&content),
                observed_at,
                refs: vec![format!("issue:{number}#{name}")],
            }),
            Err(SpecOpsError::SectionNotFound(_)) => None,
            Err(err) => return Err(err),
        };
        sections.push(SectionCompletion {
            section: name.clone(),
            bypass_path,
            readback,
        });
    }

    let evidence = CompletionEvidence { sections };
    match validate_completion_evidence(&snapshot, &ledger, &evidence) {
        Ok(()) => {
            out.push_str(&format!(
                "completion evidence for Issue #{number}: PASS ({} section(s) confirmed against the GitHub entity)\n",
                snapshot.section_hashes.len()
            ));
            Ok(0)
        }
        Err(errors) => {
            out.push_str(&format!(
                "completion evidence for Issue #{number}: BLOCKED ({} problem(s))\n",
                errors.len()
            ));
            for error in &errors {
                out.push_str(&format!("- {error}\n"));
            }
            Ok(1)
        }
    }
}

/// A whole-section write takes the place of what is there now, so it names the
/// text it was made from. Without that, a change somebody else made in the
/// meantime would be lost without a trace (managed-hooks-v2 AS-0707j-57, 59).
fn refuse_unseen_section(
    number: u64,
    section: &str,
    existing: Option<&str>,
    expected_sha256: Option<&str>,
    replaces: bool,
) -> Result<(), SpecOpsError> {
    let existing = existing.unwrap_or_default();
    let read = format!(
        "read it with issue.spec.section {{\"number\":{number},\"section\":\"{section}\"}}, redo your change on that text, and pass its data.sha256 as expected_sha256"
    );
    match expected_sha256 {
        Some(expected) if expected == gwt_github::section_sha256(existing) => Ok(()),
        Some(_) => Err(SpecOpsError::Validation(format!(
            "conflict: section '{section}' of issue #{number} changed since you read it, and nothing was written; {read}"
        ))),
        None if replaces && !existing.trim().is_empty() => Err(SpecOpsError::Validation(format!(
            "section '{section}' of issue #{number} already has text that this edit would replace, and nothing was written; {read}"
        ))),
        None => Ok(()),
    }
}

fn prepare_issue_body(
    client: &dyn gwt_github::IssueClient,
    number: u64,
    body: &str,
) -> Result<Option<String>, SpecOpsError> {
    crate::session_launch::prepare_spec_github_body(body, || {
        let can_update = client.viewer_can_update_issue(IssueNumber(number)).map_err(|error| {
            std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("cannot verify permission to correct the writer stamp of Issue #{number}: {error}"),
            )
        })?;
        if !can_update {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("permission to correct the writer stamp of Issue #{number} is required"),
            ));
        }
        Ok(())
    })
    .map_err(|error| SpecOpsError::Validation(error.to_string()))
}

fn validate_edited_issue_body(body: &str) -> Result<(), SpecOpsError> {
    crate::session_launch::prepare_spec_github_body(body, || {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "the section edit changes the Markdown context of a legacy writer stamp",
        ))
    })
    .map(|_| ())
    .map_err(|error| SpecOpsError::Validation(error.to_string()))
}

fn validate_spec_section_for_publication(content: &str) -> Result<(), SpecOpsError> {
    crate::session_launch::validate_github_spec_section(content)
        .map_err(|error| SpecOpsError::Validation(error.to_string()))
}

fn write_spec_section<E: CliEnv>(
    env: &mut E,
    out: &mut String,
    number: u64,
    section: String,
    content: String,
    expected_sha256: Option<&str>,
) -> Result<i32, SpecOpsError> {
    let content = crate::process::public_text(&content).map_err(super::io_as_api_error)?;
    validate_spec_section_for_publication(&content)?;
    let cache = Cache::new(env.cache_root());
    let client = env.client();
    let ops = SpecOps::new(ClientRef { inner: client }, cache);
    let receipt = ops.rewrite_section_preparing_body(
        IssueNumber(number),
        &SectionName(section.clone()),
        |existing, _| {
            // The same text again, as after a reply that got lost, changes nothing.
            let replaces = gwt_github::section_sha256(existing.unwrap_or_default())
                != gwt_github::section_sha256(&content);
            if replaces {
                refuse_unseen_section(number, &section, existing, expected_sha256, true)?;
            }
            Ok(content)
        },
        |body| prepare_issue_body(client, number, body),
        validate_edited_issue_body,
        validate_spec_section_for_publication,
    )?;
    super::intake_outcome::auto_record_issue_operation(
        env.repo_path(),
        "issue.spec.edit",
        super::intake_outcome::IntakeOutcomeKind::SpecUpdated,
        number,
    );
    // T-274: verified writes feed the per-owner operability ledger.
    super::artifact_operability::record_write_best_effort(
        env.repo_path(),
        number,
        &section,
        &receipt,
    );
    out.push_str(&render_write_receipt(&section, &receipt));
    Ok(0)
}

/// Render the committed-write evidence line (SPEC-3248 P7C / #3284): byte
/// count, storage shape, content hash, and the readback confirmation.
fn render_write_receipt(section: &str, receipt: &gwt_github::WriteReceipt) -> String {
    let shape = match receipt.parts {
        0 => "body".to_string(),
        1 => "1 comment part".to_string(),
        n => format!("{n} comment parts"),
    };
    if let Some(error) = &receipt.verification_error {
        return format!(
            "outcome: committed_unverified\nwrote {} bytes to section '{section}' \
             ({shape}, sha256:{})\nwrite committed; cleanup or final confirmation failed: \
             {error}\nread the section before retrying; this is not a verified write receipt\n",
            receipt.bytes, receipt.sha256
        );
    }
    format!(
        "wrote {} bytes to section '{section}' ({shape}, sha256:{}, readback verified)\n",
        receipt.bytes, receipt.sha256
    )
}

fn write_structured_spec_section<E: CliEnv>(
    env: &mut E,
    out: &mut String,
    number: u64,
    section: String,
    raw_json: &str,
    replace: bool,
    expected_sha256: Option<&str>,
) -> Result<i32, SpecOpsError> {
    let cache = Cache::new(env.cache_root());
    let client = env.client();
    let ops = SpecOps::new(ClientRef { inner: client }, cache);
    let structured = parse_structured_spec_json(&public_json(raw_json).map_err(super::io_as_api_error)?)?;
    let receipt = ops.rewrite_section_preparing_body(
        IssueNumber(number),
        &SectionName(section.clone()),
        |existing, issue_title| {
            let existing =
                existing.ok_or_else(|| SpecOpsError::SectionNotFound(section.clone()))?;
            // Without `replace` only the parts it names change.
            refuse_unseen_section(number, &section, Some(existing), expected_sha256, replace)?;
            let content = if replace {
                let title = extract_document_title(existing)
                    .unwrap_or_else(|| normalize_spec_heading_from_title(issue_title));
                render_structured_spec(&title, &structured)
            } else {
                merge_structured_spec(existing, &structured)
            };
            validate_spec_section_for_publication(&content)?;
            Ok(content)
        },
        |body| prepare_issue_body(client, number, body),
        validate_edited_issue_body,
        validate_spec_section_for_publication,
    )?;
    super::intake_outcome::auto_record_issue_operation(
        env.repo_path(),
        "issue.spec.edit",
        super::intake_outcome::IntakeOutcomeKind::SpecUpdated,
        number,
    );
    super::artifact_operability::record_write_best_effort(
        env.repo_path(),
        number,
        &section,
        &receipt,
    );
    out.push_str(&render_write_receipt(&section, &receipt));
    Ok(0)
}

/// The theme of a new SPEC Issue. An interrupted creation may have left some
/// of its sections behind, so an open SPEC with the same title is reported
/// instead of being created a second time.
fn spec_registration_theme<E: CliEnv>(
    env: &E,
    title: &str,
    theme_check: Option<&crate::themes::IssueThemeCheck>,
) -> Result<Option<u64>, SpecOpsError> {
    let theme = super::issue::registration_theme(env, theme_check)?;
    if super::pm::caller_is_registered_pm(env.repo_path()) {
        let existing = env
            .client()
            .list_recent_open_issues()?
            .into_iter()
            .find(|issue| {
                issue.title.trim() == title.trim() && gwt_github::body::is_spec_body(&issue.body)
            });
        if let Some(existing) = existing {
            return Err(SpecOpsError::Validation(format!(
                "SPEC Issue #{number} is open with this title, so no second one was created. Read it with issue.spec.read, complete missing sections with issue.spec.edit, and put it under its theme with pm.theme.link.",
                number = existing.number.0
            )));
        }
    }
    Ok(theme)
}

fn create_spec_from_markdown<E: CliEnv>(
    env: &mut E,
    out: &mut String,
    title: String,
    raw: &str,
    labels: Vec<String>,
    theme_check: Option<crate::themes::IssueThemeCheck>,
) -> Result<i32, SpecOpsError> {
    let raw = &crate::process::public_text(raw).map_err(super::io_as_api_error)?;
    let title = crate::process::public_text(&title).map_err(super::io_as_api_error)?;
    let parsed = gwt_github::extract_sections(raw)
        .map_err(|err| SpecOpsError::from(gwt_github::body::ParseError::Section(err)))?;
    let mut sections: BTreeMap<SectionName, String> = parsed
        .into_iter()
        .map(|section| (section.name, section.content))
        .collect();
    // Issue #5176: a plain body without section markers is the `spec`
    // section, never silently dropped.
    if sections.is_empty() && !raw.trim().is_empty() {
        sections.insert(SectionName(SPEC_SECTION_NAME.to_string()), raw.to_string());
    }
    let spec = sections
        .get(&SectionName(SPEC_SECTION_NAME.to_string()))
        .map_or("", String::as_str);
    spec_validate::refuse_incomplete_spec(spec, &title, &spec_validate::default_rules())
        .map_err(SpecOpsError::Validation)?;
    create_checked_spec(env, out, title, sections, labels, theme_check)
}

/// Create the Issue of a SPEC that was found complete.
fn create_checked_spec<E: CliEnv>(
    env: &mut E,
    out: &mut String,
    title: String,
    sections: BTreeMap<SectionName, String>,
    labels: Vec<String>,
    theme_check: Option<crate::themes::IssueThemeCheck>,
) -> Result<i32, SpecOpsError> {
    let theme = spec_registration_theme(env, &title, theme_check.as_ref())?;
    let cache = Cache::new(env.cache_root());
    let ops = SpecOps::new(
        ClientRef {
            inner: env.client(),
        },
        cache,
    );
    let receipts = render_create_receipts(&sections);
    let snapshot = ops.create_spec(&title, sections, &labels)?;
    super::intake_outcome::auto_record_issue_operation(
        env.repo_path(),
        "issue.spec.create",
        super::intake_outcome::IntakeOutcomeKind::SpecCreated,
        snapshot.number.0,
    );
    out.push_str(&format!(
        "created issue #{} with labels {:?}\n",
        snapshot.number.0, snapshot.labels
    ));
    out.push_str(&receipts);
    Ok(super::issue::place_registered_issue(
        env,
        theme,
        snapshot.number.0,
        out,
    ))
}

/// One `wrote N bytes to section 'NAME'` line per created section, in the
/// same shape as the `issue.spec.edit` receipt (Issue #5176 AC-2).
fn render_create_receipts(sections: &BTreeMap<SectionName, String>) -> String {
    use sha2::{Digest, Sha256};
    if sections.is_empty() {
        return "wrote no sections\n".to_string();
    }
    sections
        .iter()
        .map(|(name, content)| {
            let canonical = content.trim_matches(['\r', '\n']);
            format!(
                "wrote {} bytes to section '{}' (sha256:{:x})\n",
                canonical.len(),
                name.0,
                Sha256::digest(canonical.as_bytes())
            )
        })
        .collect()
}

/// The texts of `raw` as they may go to an Issue. They are read out of the JSON
/// first: in there a line break before a folder looks like a letter.
fn public_json(raw: &str) -> std::io::Result<String> {
    fn public(value: &mut serde_json::Value) -> std::io::Result<()> {
        match value {
            serde_json::Value::String(text) => *text = crate::process::public_text(text)?,
            serde_json::Value::Array(items) => items.iter_mut().try_for_each(public)?,
            serde_json::Value::Object(fields) => fields.values_mut().try_for_each(public)?,
            _ => {}
        }
        Ok(())
    }
    match serde_json::from_str(raw) {
        Ok(mut value) => {
            public(&mut value)?;
            Ok(value.to_string())
        }
        // The caller says what is wrong with it.
        Err(_) => Ok(raw.to_string()),
    }
}

fn create_spec_from_structured_json<E: CliEnv>(
    env: &mut E,
    out: &mut String,
    title: String,
    raw_json: &str,
    labels: Vec<String>,
    theme_check: Option<crate::themes::IssueThemeCheck>,
) -> Result<i32, SpecOpsError> {
    let structured = parse_structured_spec_json(&public_json(raw_json).map_err(super::io_as_api_error)?)?;
    let title = crate::process::public_text(&title).map_err(super::io_as_api_error)?;
    let spec = render_structured_spec(&normalize_spec_heading_from_title(&title), &structured);
    spec_validate::refuse_incomplete_spec(&spec, &title, &spec_validate::structured_rules())
        .map_err(SpecOpsError::Validation)?;
    let sections = BTreeMap::from([(SectionName(SPEC_SECTION_NAME.to_string()), spec)]);
    create_checked_spec(env, out, title, sections, labels, theme_check)
}

/// A SPEC body with every section the registration asks for.
#[cfg(test)]
pub(super) fn complete_spec(title: &str) -> String {
    format!(
        "# {title}\n\n## 背景\n\nWhy.\n\n## ユビキタス言語\n\n- **Term**: meaning\n\n\
         ## ユーザーシナリオと受け入れシナリオ\n\nA story.\n\n## 機能要件\n\n- **FR-001**: first\n\n\
         ## 成功基準\n\n- It works.\n\n## 受け入れ基準\n\n- [ ] AC-1: it works\n\n\
         ## Out of Scope\n\n- nothing\n\n## Related Artifacts\n\n- none\n"
    )
}

#[cfg(test)]
mod tests;
