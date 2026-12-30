//! The file of a specification (spec-management FR-055 to FR-059, AC-042,
//! AC-043).

use gwt_spec_links::{format, id_of_path, parse, read_json, spec_name, to_json, words};

const SAMPLE: &str = include_str!("../../../scripts/fixtures/spec-file/sample.json");
const BODY: &str = include_str!("../../../scripts/fixtures/spec-file/sample.body.txt");

/// AC-042: the one text that all three readers write out.
#[test]
fn json_is_read_as_the_same_text_everywhere() {
    let (header, body) = read_json(SAMPLE).unwrap();
    assert_eq!(body, BODY);
    assert_eq!(
        (header.id.as_str(), header.version, header.revision),
        ("sample", 3, 2)
    );
    assert_eq!(header.title, "見本 — \"引用\"と: 記号");
    assert_eq!(
        (header.depends_on, header.issues),
        (vec!["other".to_string()], vec![8153])
    );
}

#[test]
fn a_specification_is_the_same_in_both_forms() {
    let json = parse("specs/core/sample.json", SAMPLE).unwrap();
    let markdown = format!(
        "---\nid: sample\ntitle: x\nversion: 3\nstatus: current\nissues: [8153]\n---\n{BODY}"
    );
    let markdown = parse("specs/core/sample.md", &markdown).unwrap();
    assert_eq!(json.criteria, markdown.criteria);
    assert_eq!(json.criteria.len(), 10);
    assert_eq!(
        (json.version, json.issues),
        (markdown.version, markdown.issues)
    );
    for path in ["specs/core/sample.json", "specs/core/sample.md"] {
        assert_eq!(id_of_path(path), Some("sample"));
        assert_eq!(spec_name(path), "specs/core/sample");
    }
    for path in [
        "specs/rules.json",
        "specs/a/b/c.json",
        "specs/core/.json",
        "docs/a.json",
    ] {
        assert_eq!(id_of_path(path), None, "{path}");
    }
    assert_eq!(parse("specs/core/other.json", SAMPLE), None);
    assert!(words("specs/core/sample.json", SAMPLE).starts_with("見本"));
}

/// AC-043: what is wrong is told with its place.
#[test]
fn a_broken_file_says_where() {
    let wrong = |from: &str, to: &str| read_json(&SAMPLE.replacen(from, to, 1)).unwrap_err();
    assert!(wrong("\"version\": 3,", "\"version\": 3").contains("line 6 column 3"));
    assert_eq!(
        wrong("\"version\": 3,", "\"version\": \"3\","),
        "\"version\" is not a whole number"
    );
    assert_eq!(
        wrong("\"id\": \"FR-001\"", "\"id\": 1"),
        "sections[4] (機能要件)[1] is not written like an entry"
    );
    assert_eq!(read_json("[]").unwrap_err(), "the file is not a map");
}

/// The Markdown file whose text the sample writes out.
fn markdown(body: &str) -> String {
    std::format!(
        "---\nid: sample\ntitle: \"見本 — \"引用\"と: 記号\"\narea: core\nversion: 3\nrevision: 2\nstatus: current\ndepends_on:\n  - other\nissues: [8153]\nsupersedes_issues: []\n---\n{body}"
    )
}

/// AC-047: written out again, the JSON has the words it came from. The keys
/// that Markdown has no place for are not made up.
#[test]
fn markdown_goes_to_json_and_back() {
    let json = to_json("specs/core/sample.md", &markdown(BODY)).unwrap();
    let (header, body) = read_json(&json).unwrap();
    assert_eq!(body, BODY);
    assert_eq!(header, read_json(SAMPLE).unwrap().0);
    let of = |id: &str| -> serde_json::Value {
        let spec: serde_json::Value = serde_json::from_str(&json).unwrap();
        let sections = spec["sections"].as_array().unwrap().iter();
        sections
            .flat_map(|section| section["entries"].as_array().unwrap())
            .find(|entry| entry["id"] == id)
            .cloned()
            .unwrap()
    };
    assert_eq!(
        (&of("FR-001")["title"], &of("FR-001")["source"]),
        (&"題".into(), &"原典 US-1".into())
    );
    assert_eq!(of("FR-005")["status"], "unused");
    assert_eq!(
        of("FR-006")["replaced_by"],
        serde_json::json!(["other FR-002"])
    );
    assert_eq!(of("FR-007")["status"], "retired");
    assert!(of("FR-002").get("status").is_none());
    assert!(to_json("specs/core/other.md", &markdown(BODY)).is_err());
    assert!(to_json("specs/core/sample.md", BODY).is_err());
    // What JSON has no place for is named, not left behind.
    for (from, to, key) in [
        ("status:", "owner: me\nstatus:", "owner"),
        ("version: 3", "version: 1.2", "version"),
        ("[8153]", "['#8153']", "issues"),
    ] {
        let text = markdown(BODY).replacen(from, to, 1);
        let refused = to_json("specs/core/sample.md", &text).unwrap_err();
        assert!(refused.contains(&format!("`{key}`")), "{refused}");
    }
}

/// AC-047: every way the older files write a number is one rule.
#[test]
fn every_way_to_write_a_number_becomes_a_rule() {
    let rule = |line: &str| -> serde_json::Value {
        let json = to_json(
            "specs/core/sample.md",
            &markdown(&format!("## 機能要件\n\n{line}\n")),
        );
        let spec: serde_json::Value = serde_json::from_str(&json.unwrap()).unwrap();
        spec["sections"][0]["entries"][0].clone()
    };
    for (line, wanted) in [
        ("- **FR-1**: a", r#"{"id":"FR-1","text":"a"}"#),
        ("- **FR-1:** a", r#"{"id":"FR-1","text":"a"}"#),
        ("- **FR-1** a", r#"{"id":"FR-1","text":"a"}"#),
        ("* FR-1: a", r#"{"id":"FR-1","text":"a"}"#),
        ("- FR-1（b）: a", r#"{"id":"FR-1","title":"b","text":"a"}"#),
        (
            "- **FR-1 (b)**: a",
            r#"{"id":"FR-1","title":"b","text":"a"}"#,
        ),
        (
            "- **FR-1 — b**（c）: a",
            r#"{"id":"FR-1","title":"b","source":"c","text":"a"}"#,
        ),
        (
            "- **FR-1**（旧（d）節）: a",
            r#"{"id":"FR-1","source":"旧（d）節","text":"a"}"#,
        ),
        ("- **AS-PM-RUN-1**: a", r#"{"id":"AS-PM-RUN-1","text":"a"}"#),
        ("- **AS-PM-LATE**: a", r#"{"id":"AS-PM-LATE","text":"a"}"#),
        ("- FR-1〜FR-3: a", r#"{"item":"FR-1〜FR-3: a"}"#),
        ("- FR-1 は a", r#"{"item":"FR-1 は a"}"#),
        ("- **Windows-only**: a", r#"{"item":"**Windows-only**: a"}"#),
        (
            "- **FR-1**: a（廃止、2026-12-27 に明記：b。）",
            r#"{"id":"FR-1","status":"retired","text":"a（廃止、2026-12-27 に明記：b。）"}"#,
        ),
        (
            "- **FR-1**: a（廃止済み：この行のうち「b」に関わる部分は廃止）",
            r#"{"id":"FR-1","text":"a（廃止済み：この行のうち「b」に関わる部分は廃止）"}"#,
        ),
    ] {
        let wanted: serde_json::Value = serde_json::from_str(wanted).unwrap();
        assert_eq!(rule(line), wanted, "{line}");
    }
}

/// AC-043: the writer of gwt and that of the check are one.
#[test]
fn the_written_form_is_one() {
    let spec = serde_json::from_str(SAMPLE).unwrap();
    assert_eq!(format(&spec).unwrap(), SAMPLE);
}
