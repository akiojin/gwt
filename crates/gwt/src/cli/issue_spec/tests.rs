//! Test suite for `cli::issue_spec` (SPEC-1942 SC-027 split). Lives as a
//! sibling file to `mod.rs`, included via `#[cfg(test)] mod tests;`.

#![cfg(test)]

use gwt_github::client::{IssueSnapshot, IssueState, UpdatedAt};

use crate::cli::env::TestEnv;

use super::*;

#[test]
fn committed_unverified_receipt_does_not_claim_final_confirmation() {
    let mut receipt = gwt_github::WriteReceipt {
        bytes: 9,
        parts: 0,
        sha256: "content-hash".into(),
        location: "body".into(),
        comment_ids: vec![],
        largest_part_bytes: 9,
        verification_error: Some("final fetch failed".into()),
    };
    let output = render_write_receipt("tasks", &receipt);
    assert!(output.contains("outcome: committed_unverified"), "{output}");
    assert!(output.contains("write committed"), "{output}");
    assert!(output.contains("final fetch failed"), "{output}");
    assert!(!output.contains("readback verified"), "{output}");
    receipt.verification_error = None;
    let output = render_write_receipt("tasks", &receipt);
    assert!(output.contains("readback verified"), "{output}");
    assert!(!output.contains("committed_unverified"), "{output}");
}

fn sample_structured_input() -> StructuredSpecInput {
    StructuredSpecInput {
        background: Some(TextBlock::Paragraphs(vec![
            "First paragraph.".to_string(),
            "Second paragraph.".to_string(),
        ])),
        user_stories: Some(vec![StructuredUserStory {
            title: "US-9: Launch agent".to_string(),
            priority: Some("1".to_string()),
            status: Some("READY".to_string()),
            statement: None,
            as_a: Some("developer".to_string()),
            i_want: Some("a launch workflow".to_string()),
            so_that: Some("I can start quickly".to_string()),
            acceptance_scenarios: vec![
                "- Given a branch, when I open the wizard, then it lists agent options".to_string(),
                "2. Given Docker support, when selected, then runtime options appear".to_string(),
            ],
        }]),
        edge_cases: Some(vec!["- Missing branch".to_string()]),
        functional_requirements: Some(vec!["FR-999: Launch selected agent".to_string()]),
        non_functional_requirements: Some(vec!["Low latency".to_string()]),
        success_criteria: Some(vec!["1. Users can launch an agent".to_string()]),
    }
}

fn issue_body(spec: &str, tasks: &str) -> String {
    format!(
        "<!-- gwt-spec id=42 version=1 -->\n\
<!-- sections:\n\
spec=body\n\
tasks=body\n\
-->\n\
\n\
<!-- artifact:spec BEGIN -->\n\
{spec}\n\
<!-- artifact:spec END -->\n\
\n\
<!-- artifact:tasks BEGIN -->\n\
{tasks}\n\
<!-- artifact:tasks END -->\n"
    )
}

fn seed_issue(env: &TestEnv, number: u64, title: &str, spec: &str, tasks: &str, labels: &[&str]) {
    let snapshot = IssueSnapshot {
        author_login: None,
        number: IssueNumber(number),
        title: title.to_string(),
        body: issue_body(spec, tasks),
        labels: labels.iter().map(|label| (*label).to_string()).collect(),
        state: IssueState::Open,
        updated_at: UpdatedAt::new(format!("seed-{number}")),
        comments: Vec::new(),
    };
    env.client.seed(snapshot.clone());
    Cache::new(env.cache_root())
        .write_snapshot(&snapshot)
        .unwrap();
}

/// What `issue.spec.section` gives an edit to pass back.
fn shown_sha256(env: &mut TestEnv, number: u64, section: &str) -> String {
    let mut data = None;
    let command = IssueCommand::SpecReadSection {
        number,
        section: section.to_string(),
    };
    run_with_data(env, command, &mut String::new(), &mut data).expect("section");
    data.expect("data")["sha256"]
        .as_str()
        .expect("sha256")
        .to_string()
}

/// managed-hooks-v2 AS-0707j-57 / AS-0707j-59: of two edits made from the same
/// text only the first is written, and one that names no text is not either.
#[test]
fn a_section_edit_never_replaces_text_its_writer_has_not_seen() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut env = TestEnv::new(temp.path().to_path_buf());
    seed_issue(&env, 7, "SPEC: Demo", "- **FR-001**: one", "", &[]);
    let edit = |body: &str, expected_sha256: Option<&str>| IssueCommand::SpecEditSectionBody {
        number: 7,
        section: "spec".to_string(),
        body: body.to_string(),
        expected_sha256: expected_sha256.map(str::to_string),
    };
    let seen = shown_sha256(&mut env, 7, "spec");
    let refused = |env: &mut TestEnv, command| {
        run(env, command, &mut String::new())
            .unwrap_err()
            .to_string()
    };

    let error = refused(&mut env, edit("from nowhere", None));
    assert!(error.contains("already has text"), "{error}");
    assert!(error.contains("issue.spec.section"), "{error}");
    run(&mut env, edit("from A", Some(&seen)), &mut String::new()).expect("the first edit");
    let error = refused(&mut env, edit("from B", Some(&seen)));
    assert!(error.contains("changed since you read it"), "{error}");
    let mut kept = String::new();
    let read = IssueCommand::SpecReadSection {
        number: 7,
        section: "spec".to_string(),
    };
    run(&mut env, read, &mut kept).expect("read");
    assert_eq!(kept, "from A\n");

    // The reply to the first edit got lost: sending it again changes nothing.
    run(&mut env, edit("from A", Some(&seen)), &mut String::new()).expect("a repeat");
    // An empty section holds nothing to lose.
    let first = IssueCommand::SpecEditSectionBody {
        number: 7,
        section: "tasks".to_string(),
        body: "- [ ] T-001".to_string(),
        expected_sha256: None,
    };
    run(&mut env, first, &mut String::new()).expect("a first text");
    let current = shown_sha256(&mut env, 7, "spec");
    run(&mut env, edit("from B", Some(&current)), &mut String::new()).expect("redone");
}

#[test]
fn parse_and_render_structured_spec_include_all_sections() {
    let parsed = parse_structured_spec_json(
        r#"{
            "background": ["First paragraph.", "Second paragraph."],
            "user_stories": [{
                "title": "Launch agent",
                "priority": "P0",
                "statement": "As a developer, I want to launch an agent, so that I can work faster.",
                "acceptance_scenarios": ["Given a branch, when I launch, then the agent starts"]
            }],
            "edge_cases": ["Missing branch"],
            "functional_requirements": ["Launch selected agent"],
            "non_functional_requirements": ["Low latency"],
            "success_criteria": ["Agents launch from the selected branch"]
        }"#,
    )
    .expect("parse structured json");
    let rendered = render_structured_spec("Launch agents from GUI", &parsed);

    assert!(rendered.starts_with("# Launch agents from GUI\n"));
    assert!(rendered.contains("## Background"));
    assert!(rendered.contains("First paragraph.\n\nSecond paragraph."));
    assert!(rendered.contains("## User Stories"));
    assert!(rendered.contains("### US-1: Launch agent (P0)"));
    assert!(rendered.contains("**Acceptance Scenarios:**"));
    assert!(rendered.contains("## Edge Cases"));
    assert!(rendered.contains("- Missing branch"));
    assert!(rendered.contains("## Functional Requirements"));
    assert!(rendered.contains("- **FR-001**: Launch selected agent"));
    assert!(rendered.contains("## Non-Functional Requirements"));
    assert!(rendered.contains("- **NFR-001**: Low latency"));
    assert!(rendered.contains("## Success Criteria"));
    assert!(rendered.contains("- **SC-001**: Agents launch from the selected branch"));

    let err = parse_structured_spec_json("{not-json").unwrap_err();
    assert!(err.to_string().contains("invalid spec json"));
}

#[test]
fn merge_structured_spec_updates_known_sections_and_preserves_unknown_content() {
    let existing = r#"# SPEC: Launch agents

## Background

Old background.

## User Stories

### US-1: Old story

Old statement.

## Custom Notes

Keep this note.
"#;
    let patch = StructuredSpecInput {
        background: Some(TextBlock::Text(String::new())),
        user_stories: sample_structured_input().user_stories,
        edge_cases: Some(vec!["New edge".to_string()]),
        functional_requirements: None,
        non_functional_requirements: None,
        success_criteria: None,
    };

    let merged = merge_structured_spec(existing, &patch);

    assert!(merged.starts_with("# SPEC: Launch agents\n"));
    assert!(!merged.contains("## Background"));
    assert!(merged.contains("### US-1: Launch agent (P1) -- READY"));
    assert!(merged.contains("## Edge Cases"));
    assert!(merged.contains("- New edge"));
    assert!(merged.contains("## Custom Notes"));
    assert!(merged.contains("Keep this note."));
}

#[test]
fn split_and_normalize_helpers_strip_labels_and_build_story_text() {
    let existing = r#"# SPEC-77: Launch agents

## Background

Background text.

## User Stories

### US-1: Existing story

Statement.

## Extra

Preserve me.
"#;

    let (title, known, unknown) = split_structured_spec(existing);
    assert_eq!(title, "SPEC-77: Launch agents");
    assert_eq!(
        extract_document_title(existing),
        Some("SPEC-77: Launch agents".to_string())
    );
    assert_eq!(
        normalize_spec_heading_from_title("SPEC-77: Launch agents"),
        "Launch agents"
    );
    assert!(known.contains_key("Background"));
    assert!(known.contains_key("User Stories"));
    assert_eq!(unknown, vec!["## Extra\n\nPreserve me.".to_string()]);

    assert_eq!(
        build_user_story_statement(
            &sample_structured_input()
                .user_stories
                .unwrap()
                .into_iter()
                .next()
                .unwrap()
        ),
        Some("As developer, I want a launch workflow, so that I can start quickly.".to_string())
    );
    assert_eq!(
        normalize_user_story_title("US-9: Launch agent"),
        "Launch agent"
    );
    assert_eq!(normalize_priority("1"), "P1");
    assert_eq!(strip_list_marker("2. Listed item"), "Listed item");
    assert_eq!(strip_list_marker("- Bullet item"), "Bullet item");
    assert_eq!(
        strip_requirement_label("- **FR-001**: Requirement text"),
        "Requirement text"
    );
    assert_eq!(
        render_background_section(&TextBlock::Text("  ".to_string())),
        None
    );
    assert_eq!(
        render_bullet_section("Edge Cases", &[String::new(), "- case".to_string()]),
        Some("## Edge Cases\n\n- case".to_string())
    );
    assert_eq!(
        render_numbered_requirement_section(
            "Functional Requirements",
            "FR",
            &["FR-009: Requirement".to_string()],
        ),
        Some("## Functional Requirements\n\n- **FR-001**: Requirement".to_string())
    );
}

#[test]
fn read_cli_input_uses_stdin_and_named_files() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut env = TestEnv::new(temp.path().to_path_buf());
    env.stdin = "from-stdin".to_string();
    env.files
        .insert("spec.json".to_string(), "from-file".to_string());

    assert_eq!(read_cli_input(&mut env, None).unwrap(), "from-stdin");
    assert_eq!(
        read_cli_input(&mut env, Some("spec.json")).unwrap(),
        "from-file"
    );
}

#[test]
fn parse_supports_list_create_pull_repair_and_edit_modes() {
    let args = [
        "list".to_string(),
        "--state".to_string(),
        "closed".to_string(),
    ];
    let refs = args.iter().collect::<Vec<_>>();
    assert!(matches!(
        parse(&refs),
        Ok(IssueCommand::SpecList { state })
            if state.as_deref() == Some("closed")
    ));

    let args = [
        "create".to_string(),
        "--json".to_string(),
        "--title".to_string(),
        "SPEC: Launch".to_string(),
        "--label".to_string(),
        "documentation".to_string(),
        "-f".to_string(),
        "spec.json".to_string(),
    ];
    let refs = args.iter().collect::<Vec<_>>();
    assert!(matches!(
        parse(&refs),
        Ok(IssueCommand::SpecCreateJson { title, file, labels })
            if title == "SPEC: Launch"
                && file.as_deref() == Some("spec.json")
                && labels == vec!["documentation".to_string()]
    ));

    let args = ["create".to_string(), "--help".to_string()];
    let refs = args.iter().collect::<Vec<_>>();
    assert!(matches!(parse(&refs), Ok(IssueCommand::SpecCreateHelp)));

    let args = [
        "1942".to_string(),
        "--edit".to_string(),
        "spec".to_string(),
        "--json".to_string(),
        "--replace".to_string(),
        "-f".to_string(),
        "update.json".to_string(),
    ];
    let refs = args.iter().collect::<Vec<_>>();
    assert!(matches!(
        parse(&refs),
        Ok(IssueCommand::SpecEditSectionJson {
            number,
            section,
            file,
            replace,
            ..
        })
            if number == 1942
                && section == "spec"
                && file.as_deref() == Some("update.json")
                && replace
    ));

    let args = ["pull".to_string(), "--all".to_string(), "77".to_string()];
    let refs = args.iter().collect::<Vec<_>>();
    assert!(matches!(
        parse(&refs),
        Ok(IssueCommand::SpecPull { all, numbers }) if all && numbers == vec![77]
    ));

    let args = ["repair".to_string(), "77".to_string()];
    let refs = args.iter().collect::<Vec<_>>();
    assert!(matches!(
        parse(&refs),
        Ok(IssueCommand::SpecRepair { number, archive_comments, .. })
            if number == 77 && archive_comments.is_empty()
    ));

    let args = [
        "77".to_string(),
        "--rename".to_string(),
        "SPEC: Renamed".to_string(),
    ];
    let refs = args.iter().collect::<Vec<_>>();
    assert!(matches!(
        parse(&refs),
        Ok(IssueCommand::SpecRename { number, title })
            if number == 77 && title == "SPEC: Renamed"
    ));

    let args = ["create".to_string(), "--title".to_string()];
    let refs = args.iter().collect::<Vec<_>>();
    assert!(matches!(
        parse(&refs),
        Err(CliParseError::MissingFlag("--title"))
    ));

    let args = [
        "77".to_string(),
        "--rename".to_string(),
        "SPEC: Renamed".to_string(),
        "--json".to_string(),
    ];
    let refs = args.iter().collect::<Vec<_>>();
    assert!(matches!(parse(&refs), Err(CliParseError::Usage)));

    let args = ["list".to_string(), "--bogus".to_string()];
    let refs = args.iter().collect::<Vec<_>>();
    assert!(matches!(
        parse(&refs),
        Err(CliParseError::UnknownSubcommand(value)) if value == "--bogus"
    ));
}

#[test]
fn run_supports_read_create_pull_repair_and_rename_workflows() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut env = TestEnv::new(temp.path().to_path_buf());
    seed_issue(
        &env,
        42,
        "SPEC: Launch agents",
        "spec body",
        "tasks body",
        &[],
    );

    let mut out = String::new();
    assert_eq!(
        run(&mut env, IssueCommand::SpecReadAll { number: 42 }, &mut out).unwrap(),
        0
    );
    assert!(out.contains("=== spec ===\nspec body"));
    assert!(out.contains("=== tasks ===\ntasks body"));

    out.clear();
    assert_eq!(
        run(
            &mut env,
            IssueCommand::SpecReadSection {
                number: 42,
                section: "tasks".to_string(),
            },
            &mut out,
        )
        .unwrap(),
        0
    );
    assert_eq!(out, "tasks body\n");

    out.clear();
    assert_eq!(
        run(
            &mut env,
            IssueCommand::SpecList {
                state: Some("open".to_string()),
            },
            &mut out,
        )
        .unwrap(),
        0
    );
    assert!(out.starts_with("Issue #42 [OPEN] SPEC: Launch agents"));

    for (state, answer) in [
        (Some("closed"), "No closed SPEC Issues\n"),
        (Some("open"), "No open SPEC Issues\n"),
        (None, "No SPEC Issues\n"),
    ] {
        let mut none = TestEnv::new(temp.path().join("no-specs"));
        out.clear();
        let list = IssueCommand::SpecList {
            state: state.map(str::to_string),
        };
        assert_eq!(run(&mut none, list, &mut out).unwrap(), 0);
        assert_eq!(out, answer);
    }

    env.files.insert(
        "legacy.md".to_string(),
        issue_body(
            &complete_spec("SPEC: Created from markdown"),
            "created tasks",
        ),
    );
    out.clear();
    assert_eq!(
        run(
            &mut env,
            IssueCommand::SpecCreate {
                title: "SPEC: Created from markdown".to_string(),
                file: "legacy.md".to_string(),
                labels: vec!["design".to_string()],
            },
            &mut out,
        )
        .unwrap(),
        0
    );
    assert!(out.contains("created issue #43"));

    env.stdin = serde_json::json!({
        "background": "Created from json",
        "user_stories": [{"title": "Launch", "statement": "As a user, I launch an agent."}],
        "functional_requirements": ["Launch from the CLI"],
        "success_criteria": ["Agents launch from CLI"]
    })
    .to_string();
    out.clear();
    assert_eq!(
        run(
            &mut env,
            IssueCommand::SpecCreateJson {
                title: "SPEC: Created from json".to_string(),
                file: None,
                labels: vec!["design".to_string()],
            },
            &mut out,
        )
        .unwrap(),
        0
    );
    assert!(out.contains("created issue #44"));

    out.clear();
    assert_eq!(
        run(&mut env, IssueCommand::SpecCreateHelp, &mut out).unwrap(),
        0
    );
    assert!(out.contains("Input JSON schema:"));

    out.clear();
    assert_eq!(
        run(
            &mut env,
            IssueCommand::SpecPull {
                all: true,
                numbers: Vec::new(),
            },
            &mut out,
        )
        .unwrap(),
        0
    );
    assert_eq!(out, "pulled all SPEC issues\n");

    out.clear();
    env.client
        .fail_next_fetch(gwt_github::ApiError::Network("reset".into()));
    let pull_all = IssueCommand::SpecPull {
        all: true,
        numbers: Vec::new(),
    };
    assert_eq!(run(&mut env, pull_all, &mut out).unwrap(), 1);
    assert!(out.contains("these failed:\n#"), "{out}");
    assert!(out.contains("network error: reset"), "{out}");

    out.clear();
    assert_eq!(
        run(
            &mut env,
            IssueCommand::SpecPull {
                all: false,
                numbers: vec![42],
            },
            &mut out,
        )
        .unwrap(),
        0
    );
    assert_eq!(out, "pulled Issue #42\n");

    let err = run(
        &mut env,
        IssueCommand::SpecPull {
            all: false,
            numbers: Vec::new(),
        },
        &mut out,
    )
    .unwrap_err();
    assert!(err.to_string().contains("pull requires --all or <n>"));

    out.clear();
    assert_eq!(
        run(
            &mut env,
            IssueCommand::SpecRepair {
                number: 42,
                archive_comments: Vec::new(),
                wrap_body: false,
            },
            &mut out
        )
        .unwrap(),
        0
    );
    // #4838: the old wording claimed a repair the operation never performed —
    // it only re-read the section. A fixture with well-formed markers now says
    // so explicitly, and a genuine repair names the artifacts it rewrote.
    assert_eq!(
        out,
        "refreshed cache for Issue #42; no artifact needed repair\n"
    );

    let orphan = env
        .client
        .create_comment(
            IssueNumber(42),
            "<!-- artifact:tasks BEGIN part=1/9 -->\nold tasks\n<!-- artifact:tasks END part=1/9 -->",
        )
        .unwrap();
    out.clear();
    assert_eq!(
        run(
            &mut env,
            IssueCommand::SpecRepair {
                number: 42,
                archive_comments: vec![orphan.id.0],
                wrap_body: false,
            },
            &mut out
        )
        .unwrap(),
        0
    );
    assert_eq!(
        out,
        format!(
            "archived 1 orphan artifact comment(s) for Issue #42: comment:{} (payload preserved)\n",
            orphan.id.0,
        )
    );

    out.clear();
    assert_eq!(
        run(
            &mut env,
            IssueCommand::SpecRename {
                number: 42,
                title: "SPEC: Renamed".to_string(),
            },
            &mut out,
        )
        .unwrap(),
        0
    );
    assert!(out.contains("renamed issue #42 to 'SPEC: Renamed'"));
    let cache = Cache::new(env.cache_root());
    assert_eq!(
        cache.load_entry(IssueNumber(42)).unwrap().snapshot.title,
        "SPEC: Renamed"
    );
}

#[test]
fn run_edit_commands_cover_plain_and_structured_json_paths() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut env = TestEnv::new(temp.path().to_path_buf());
    seed_issue(
        &env,
        7,
        "SPEC: Launch agents",
        "# Launch agents\n\n## Background\n\nOld background.",
        "old tasks",
        &[],
    );

    env.files
        .insert("tasks.md".to_string(), "updated tasks".to_string());
    let mut out = String::new();
    assert_eq!(
        run(
            &mut env,
            IssueCommand::SpecEditSection {
                number: 7,
                section: "tasks".to_string(),
                file: "tasks.md".to_string(),
                expected_sha256: Some(gwt_github::section_sha256("old tasks")),
            },
            &mut out,
        )
        .unwrap(),
        0
    );
    assert!(out.contains("wrote 13 bytes to section 'tasks'"));

    out.clear();
    env.stdin = serde_json::json!({
        "background": ["New background"],
        "edge_cases": ["Missing branch"]
    })
    .to_string();
    assert_eq!(
        run(
            &mut env,
            IssueCommand::SpecEditSectionJson {
                number: 7,
                section: "spec".to_string(),
                file: None,
                replace: false,
                expected_sha256: None,
            },
            &mut out,
        )
        .unwrap(),
        0
    );
    let cache = Cache::new(env.cache_root());
    let merged_body = cache.load_entry(IssueNumber(7)).unwrap().snapshot.body;
    assert!(merged_body.contains("## Background\n\nNew background"));
    assert!(merged_body.contains("## Edge Cases"));

    env.files.insert(
        "replace.json".to_string(),
        serde_json::json!({
            "background": "Replacement background",
            "success_criteria": ["Replacement criteria"]
        })
        .to_string(),
    );
    out.clear();
    let shown = shown_sha256(&mut env, 7, "spec");
    assert_eq!(
        run(
            &mut env,
            IssueCommand::SpecEditSectionJson {
                number: 7,
                section: "spec".to_string(),
                file: Some("replace.json".to_string()),
                replace: true,
                expected_sha256: Some(shown),
            },
            &mut out,
        )
        .unwrap(),
        0
    );
    let replaced_body = Cache::new(env.cache_root())
        .load_entry(IssueNumber(7))
        .unwrap()
        .snapshot
        .body;
    assert!(replaced_body.contains("# Launch agents"));
    assert!(replaced_body.contains("Replacement background"));
    assert!(replaced_body.contains("## Success Criteria"));
    assert!(!replaced_body.contains("## Edge Cases"));

    let err = run(
        &mut env,
        IssueCommand::SpecEditSectionJson {
            number: 7,
            section: "tasks".to_string(),
            file: None,
            replace: false,
            expected_sha256: None,
        },
        &mut out,
    )
    .unwrap_err();
    assert!(err
        .to_string()
        .contains("structured JSON edit only supports section 'spec'"));
}

#[test]
fn issue_8630_spec_creation_ignores_legacy_label() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut env = TestEnv::new(temp.path().to_path_buf());
    let code = run(
        &mut env,
        IssueCommand::SpecCreateBody {
            title: "SPEC: Demo".to_string(),
            body: complete_spec("SPEC: Demo"),
            labels: vec!["auto-merge".to_string()],
            theme_check: None,
        },
        &mut String::new(),
    )
    .expect("a complete SPEC is accepted");
    assert_eq!(code, 0);
}

/// spec-registration-skill AC-002 / AC-003: an incomplete SPEC makes no Issue,
/// and the refusal names everything that is missing.
#[test]
fn an_incomplete_spec_creates_no_issue() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut env = TestEnv::new(temp.path().to_path_buf());
    let title = "SPEC: Demo";
    let gap =
        complete_spec(title).replace("- **FR-001**: first", "- **FR-001**: a\n- **FR-003**: b");
    let open = complete_spec(title).replace("Why.", "[NEEDS CLARIFICATION]");
    for (title, body, missing) in [
        (title, String::new(), "## 背景"),
        (
            title,
            complete_spec(title).replace("## 受け入れ基準", "## Notes"),
            "## 受け入れ基準",
        ),
        (title, complete_spec("SPEC: Other"), "h1"),
        (title, gap, "## 機能要件"),
        (title, open, "body"),
        ("Demo", complete_spec("Demo"), "title"),
    ] {
        let command = IssueCommand::SpecCreateBody {
            title: title.to_string(),
            body,
            labels: Vec::new(),
            theme_check: None,
        };
        let refusal = run(&mut env, command, &mut String::new())
            .unwrap_err()
            .to_string();
        assert!(refusal.contains(&format!("\n- {missing}:")), "{refusal}");
    }
    let structured = IssueCommand::SpecCreateJsonBody {
        title: title.to_string(),
        body: r#"{"background": "Why."}"#.to_string(),
        labels: Vec::new(),
        theme_check: None,
    };
    let refusal = run(&mut env, structured, &mut String::new())
        .unwrap_err()
        .to_string();
    assert!(refusal.contains("## 成功基準"), "{refusal}");
    assert!(!env
        .client
        .call_log()
        .iter()
        .any(|call| call.starts_with("create_issue")));
}

#[test]
fn issue_8630_spec_edit_is_independent_of_launch_admission() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut env = TestEnv::new(temp.path().to_path_buf());
    seed_issue(
        &env,
        9,
        "SPEC: Guarded",
        "# SPEC: Guarded\n\n## 受け入れ基準\n\n- [ ] AC-1: present\n",
        "tasks",
        &["design", "auto-merge"],
    );

    let mut out = String::new();
    let shown = shown_sha256(&mut env, 9, "spec");
    let code = run(
        &mut env,
        IssueCommand::SpecEditSectionBody {
            number: 9,
            section: "spec".to_string(),
            body: "# SPEC: Guarded\n\n## 成功基準\n\n- [ ] AC-1: misplaced\n".to_string(),
            expected_sha256: Some(shown),
        },
        &mut out,
    )
    .unwrap();
    assert_eq!(code, 0);
    out.clear();
    assert_eq!(
        run(
            &mut env,
            IssueCommand::SpecEditSectionBody {
                number: 9,
                section: "tasks".to_string(),
                body: "- [ ] T-001: anything".to_string(),
                expected_sha256: Some(gwt_github::section_sha256("tasks")),
            },
            &mut out,
        )
        .unwrap(),
        0
    );
    seed_issue(&env, 10, "SPEC: Manual", "spec body", "tasks", &["design"]);
    out.clear();
    assert_eq!(
        run(
            &mut env,
            IssueCommand::SpecEditSectionBody {
                number: 10,
                section: "spec".to_string(),
                body: "free text".to_string(),
                expected_sha256: Some(gwt_github::section_sha256("spec body")),
            },
            &mut out,
        )
        .unwrap(),
        0
    );
}

/// Issue #4146 AC-4: the audit names the closed SPECs whose `tasks` section
/// carries checkbox-less task rows — the shape that read as "all complete" —
/// and leaves a fully tracked SPEC out of the report.
#[test]
fn spec_audit_reports_closed_specs_with_untracked_task_rows() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut env = TestEnv::new(temp.path().to_path_buf());
    seed_closed_spec(
        &env,
        3700,
        "SPEC: perf instrumentation",
        "- [x] T001\n- [x] T002\n- T010 never tracked\n- T011 never tracked\n",
    );
    seed_closed_spec(
        &env,
        3800,
        "SPEC: fully tracked",
        "- [x] T001\n- [ ] T002\n",
    );

    let mut out = String::new();
    assert_eq!(
        run(&mut env, IssueCommand::SpecAudit { state: None }, &mut out).unwrap(),
        0
    );

    assert!(
        out.contains(
            "Issue #3700 [CLOSED] completed=2 open=2 untracked=2 SPEC: perf instrumentation"
        ),
        "untracked rows are reported with their counts: {out}"
    );
    assert!(
        !out.contains("#3800"),
        "a SPEC whose rows all carry checkboxes is not flagged: {out}"
    );
    assert!(
        out.contains("audit: scanned 2, flagged 1, no tasks section 0, unreadable 0"),
        "the scan reports its own coverage: {out}"
    );
}

#[test]
fn spec_audit_parse_accepts_state_flag() {
    let args = [
        "audit".to_string(),
        "--state".to_string(),
        "all".to_string(),
    ];
    let refs = args.iter().collect::<Vec<_>>();
    assert!(matches!(
        parse(&refs),
        Ok(IssueCommand::SpecAudit { state }) if state.as_deref() == Some("all")
    ));
}

fn seed_closed_spec(env: &TestEnv, number: u64, title: &str, tasks: &str) {
    let snapshot = IssueSnapshot {
        author_login: None,
        number: IssueNumber(number),
        title: title.to_string(),
        body: issue_body("spec body", tasks),
        labels: vec!["design".to_string()],
        state: IssueState::Closed,
        updated_at: UpdatedAt::new(format!("seed-{number}")),
        comments: Vec::new(),
    };
    env.client.seed(snapshot.clone());
    Cache::new(env.cache_root())
        .write_snapshot(&snapshot)
        .unwrap();
}

// --- Issue #4541: the lint pre-gate and the completion evidence gate ----
/// Issue #4541: the operations must reach `issue_spec::run` through the same
/// dispatch a `gwtd` envelope takes. Calling `super::run` directly would have
/// hidden the missing routing arm that panicked on the first real invocation.
fn route<E: crate::cli::CliEnv>(
    env: &mut E,
    cmd: IssueCommand,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    crate::cli::issue::run(env, cmd, out)
}

/// A `TestEnv` whose `repo_path` is a real git worktree and whose `HOME` is a
/// temp dir, so the inspection state lands somewhere disposable.
struct LintFixture {
    env: TestEnv,
    _cache: tempfile::TempDir,
    _repo: tempfile::TempDir,
    _home: tempfile::TempDir,
    _home_var: gwt_core::test_support::ScopedGwtHome,
    _lock: gwt_core::test_support::EnvLockGuard,
}

fn lint_fixture(number: u64, spec: &str, tasks: &str) -> LintFixture {
    let lock = crate::env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home_root = gwt_config::home::user_home().expect("isolated test home root");
    gwt_config::home::assert_test_path(&home_root);
    std::fs::create_dir_all(&home_root).expect("test home root");
    let home = tempfile::tempdir_in(home_root).expect("home");
    let home_var = gwt_core::test_support::ScopedGwtHome::set(home.path());
    let cache = tempfile::tempdir().expect("cache");
    let repo = tempfile::tempdir().expect("repo");
    crate::cli::trusted_store::init_git_repo_with_origin(repo.path());

    let mut env = TestEnv::new(cache.path().to_path_buf());
    env.repo_path = repo.path().to_path_buf();
    seed_issue(&env, number, "SPEC: lint fixture", spec, tasks, &["design"]);

    LintFixture {
        env,
        _cache: cache,
        _repo: repo,
        _home: home,
        _home_var: home_var,
        _lock: lock,
    }
}

fn lint_command(number: u64) -> IssueCommand {
    IssueCommand::SpecLint {
        number,
        sections: vec!["spec".to_string(), "tasks".to_string()],
        snapshot: true,
        directive_epoch: None,
        phase_slice: None,
    }
}

#[test]
fn spec_lint_reports_missing_references_and_orphan_parts() {
    use gwt_github::client::{CommentId, CommentSnapshot};

    let mut fixture = lint_fixture(4613, "- **FR-001**: one", "- [ ] T-001: do");
    let mut snapshot = Cache::new(fixture.env.cache_root())
        .load_entry(IssueNumber(4613))
        .unwrap()
        .snapshot;
    snapshot.body = snapshot
        .body
        .replace("tasks=body", "tasks=comment:111,comment:222");
    snapshot.comments = vec![CommentSnapshot {
        id: CommentId(333),
        body: "<!-- artifact:tasks BEGIN part=1/2 -->\nrecovered task\n<!-- artifact:tasks END part=1/2 -->".into(),
        updated_at: UpdatedAt::new("orphan"), origin: None,
    }];
    fixture.env.client.seed(snapshot);

    let mut out = String::new();
    let code = route(&mut fixture.env, lint_command(4613), &mut out).unwrap();
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("missing: section=tasks comment:111"), "{out}");
    assert!(out.contains("missing: section=tasks comment:222"), "{out}");
    assert!(
        out.contains("orphan: section=tasks comment:333 part=1/2"),
        "{out}"
    );
    assert!(
        crate::cli::intake_inspection::load_snapshot(fixture.env.repo_path(), 4613)
            .unwrap()
            .is_none(),
        "broken routing must not produce an inspection snapshot"
    );
}

/// AC-1 / AC-3 / AC-4 / AC-5 through the operation surface: the lint runs,
/// its findings land in the snapshot and the ledger without billing the
/// reviewer, and the reviewer gets the four-item checklist.
#[test]
fn spec_lint_finalizes_the_snapshot_and_seeds_the_ledger() {
    let mut fixture = lint_fixture(
        4541,
        "- **FR-001**: one\n- **FR-001**: one again\n",
        "- [ ] T-001: do\n",
    );
    let mut out = String::new();
    let code = route(&mut fixture.env, lint_command(4541), &mut out).unwrap();

    assert_eq!(code, 1, "a critical finding must make the gate fail: {out}");
    assert!(out.contains("2 section(s) scanned"), "{out}");
    assert!(out.contains("numbering_duplicate"), "{out}");
    assert!(
        out.contains("0 charged to reviewer budget"),
        "machine findings must not bill the reviewer: {out}"
    );
    for item in gwt_skills::inspection_guidance::REVIEWER_CHECKLIST {
        assert!(
            out.contains(item.id),
            "checklist item {} missing: {out}",
            item.id
        );
    }

    let snapshot = crate::cli::intake_inspection::load_snapshot(fixture.env.repo_path(), 4541)
        .unwrap()
        .expect("snapshot persisted");
    assert_eq!(snapshot.lint.critical_count, 1);
    assert_eq!(snapshot.lint.sections_scanned, vec!["spec", "tasks"]);
    assert_eq!(snapshot.section_hashes.len(), 2);

    let ledger = crate::cli::intake_inspection::load_ledger(fixture.env.repo_path(), 4541)
        .unwrap()
        .expect("ledger persisted");
    assert_eq!(ledger.entries.len(), snapshot.lint.finding_count);
    assert!(ledger.reviewer_budget_entries().is_empty());
    assert_eq!(ledger.undisposed_critical().len(), 1);
}

/// AC-6: completion needs a snapshot first — there is no evidence to check
/// without one.
#[test]
fn spec_inspection_complete_requires_a_snapshot_first() {
    let mut fixture = lint_fixture(4542, "- **FR-001**: one\n", "- [ ] T-001: do\n");
    let mut out = String::new();
    let code = route(
        &mut fixture.env,
        IssueCommand::SpecInspectionComplete { number: 4542 },
        &mut out,
    )
    .unwrap();
    assert_eq!(code, 1);
    assert!(out.contains("run issue.spec.lint first"), "{out}");
}

/// AC-6: with a clean lint and a GitHub-entity readback that matches the
/// snapshot, completion passes.
#[test]
fn spec_inspection_complete_passes_on_a_matching_github_readback() {
    let mut fixture = lint_fixture(4543, "- **FR-001**: one\n", "- [ ] T-001: do\n");
    let mut out = String::new();
    assert_eq!(
        route(&mut fixture.env, lint_command(4543), &mut out).unwrap(),
        0,
        "clean artifact: {out}"
    );

    out.clear();
    let code = route(
        &mut fixture.env,
        IssueCommand::SpecInspectionComplete { number: 4543 },
        &mut out,
    )
    .unwrap();
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("PASS"), "{out}");
    assert!(out.contains("2 section(s) confirmed"), "{out}");
}

/// AC-6: an undisposed critical finding blocks completion even though the
/// readback itself is fine.
#[test]
fn spec_inspection_complete_blocks_on_an_undisposed_critical_finding() {
    let mut fixture = lint_fixture(
        4544,
        "- **FR-001**: one\n- **FR-001**: one again\n",
        "- [ ] T-001: do\n",
    );
    let mut out = String::new();
    assert_eq!(
        route(&mut fixture.env, lint_command(4544), &mut out).unwrap(),
        1
    );

    out.clear();
    let code = route(
        &mut fixture.env,
        IssueCommand::SpecInspectionComplete { number: 4544 },
        &mut out,
    )
    .unwrap();
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("BLOCKED"), "{out}");
    assert!(out.contains("has no disposition"), "{out}");
}

/// AC-6: a section edited after the snapshot no longer matches it, so the
/// readback cannot settle completion.
#[test]
fn spec_inspection_complete_blocks_when_the_artifact_moved_under_the_snapshot() {
    let mut fixture = lint_fixture(4545, "- **FR-001**: one\n", "- [ ] T-001: do\n");
    let mut out = String::new();
    assert_eq!(
        route(&mut fixture.env, lint_command(4545), &mut out).unwrap(),
        0,
        "{out}"
    );

    out.clear();
    route(
        &mut fixture.env,
        IssueCommand::SpecEditSectionBody {
            number: 4545,
            section: "spec".to_string(),
            body: "- **FR-001**: one, revised\n".to_string(),
            expected_sha256: Some(gwt_github::section_sha256("- **FR-001**: one\n")),
        },
        &mut out,
    )
    .unwrap();

    out.clear();
    let code = route(
        &mut fixture.env,
        IssueCommand::SpecInspectionComplete { number: 4545 },
        &mut out,
    )
    .unwrap();
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("BLOCKED"), "{out}");
    assert!(out.contains("snapshot recorded"), "{out}");
}

// Issue #5176 AC-1/AC-2: a plain markdown body (no section markers) must not be
// silently dropped; it is stored as the `spec` section and the receipt names it.
#[test]
fn spec_create_plain_body_is_stored_as_spec_section_with_receipt() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut env = TestEnv::new(temp.path().to_path_buf());
    let body = complete_spec("SPEC: Plain").replace("Why.", "plain body without markers");
    let mut out = String::new();
    let code = run(
        &mut env,
        IssueCommand::SpecCreateBody {
            title: "SPEC: Plain".to_string(),
            body: body.to_string(),
            labels: Vec::new(),
            theme_check: None,
        },
        &mut out,
    )
    .expect("plain body create succeeds");
    assert_eq!(code, 0);
    let stored = body.trim_end_matches('\n');
    assert!(
        out.contains(&format!("wrote {} bytes to section 'spec'", stored.len())),
        "out = {out}"
    );
    let number: u64 = out
        .split('#')
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .expect("created issue number in output");

    let mut read = String::new();
    run(
        &mut env,
        IssueCommand::SpecReadSection {
            number,
            section: "spec".to_string(),
        },
        &mut read,
    )
    .expect("spec section is readable");
    assert!(read.contains("plain body without markers"), "read = {read}");
}
