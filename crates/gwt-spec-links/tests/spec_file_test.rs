//! The file of a specification (spec-management FR-055 to FR-059, AC-042,
//! AC-043).

use gwt_spec_links::{id_of_path, parse, read_json, spec_name, words};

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
    assert_eq!(json.criteria.len(), 9);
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
