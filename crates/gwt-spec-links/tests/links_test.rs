//! spec-management FR-043, AC-026 and AC-027.

use gwt_spec_links::{parse, role, test_lines, Links, Role, Spec, Specs};

fn spec(id: &str, fields: &str, body: &str) -> Spec {
    let text = format!("---\nid: {id}\ntitle: t\nversion: 3\n{fields}\n---\n\n{body}");
    parse(&format!("specs/core/{id}.md"), &text).expect("a specification")
}

fn specs() -> Specs {
    Specs::new([
        spec(
            "launch-resolver",
            "status: current\nissues:\n  - 8149\nsupersedes_issues: []",
            "## 機能要件\n\n- **FR-001**: 一つ目\n- **FR-002（並び）**: 二つ目\n  続き\n- FR-003: 太字でない\n- **FR-004**: 四つ目\n\nFR-009 は定義ではない。\n",
        ),
        spec(
            "seat-host",
            "status: current\nissues: []\nsupersedes_issues: [2359]",
            "- **FR-563**: 席\n- **AC-001**: 確かめ\n",
        ),
        spec("scheduler", "status: current\nissues: []", "- **FR-040**: 順番\n"),
        spec("old-window", "status: retired\nissues: []", "- **FR-001**: 廃止\n"),
    ])
}

fn criteria(links: &Links, path: &str, id: &str) -> Vec<String> {
    links
        .of_file(path)
        .and_then(|specs| specs.get(id))
        .map(|criteria| criteria.iter().cloned().collect())
        .unwrap_or_default()
}

#[test]
fn a_specification_is_read_with_both_ways_to_write_a_criterion() {
    let specs = specs();
    let read = &specs.by_id["launch-resolver"];
    let ids: Vec<&str> = read.criteria.keys().map(String::as_str).collect();
    assert_eq!(ids, ["FR-001", "FR-002", "FR-003", "FR-004"]);
    assert_eq!(read.criteria["FR-002"], "- **FR-002（並び）**: 二つ目 続き");
    assert_eq!(read.version, 3);
    assert!(!specs.by_id["old-window"].current);
    assert!(parse("specs/README.md", "---\nid: README\n---\n").is_none());
    assert!(parse("specs/core/a.md", "---\nid: b\n---\n").is_none());
}

/// AC-026: comments give the links, both ways, with what is code and what is
/// a test.
#[test]
fn comments_tie_files_and_criteria_both_ways() {
    let specs = specs();
    let mut links = Links::default();
    let text = "\
//! Which place starts next (launch-resolver FR-001).
/// specs/core/launch-resolver.md FR-002〜FR-004: the order
/// goes on here, and AC-001 is of the same name only where it exists.
fn order() {} // SPEC #2359 FR-563

// Issue #2359 AC-001: the seat. Issue #4520 AC-2 is nobody's.
fn seat() {}

#[cfg(test)]
mod tests {
    /// seat-host AC-001
    #[test]
    fn seat_is_kept() {}
}
";
    links.read_file(&specs, "src/launch.rs", text);
    assert_eq!(
        criteria(&links, "src/launch.rs", "launch-resolver"),
        ["FR-001", "FR-002", "FR-003", "FR-004"]
    );
    assert_eq!(
        criteria(&links, "src/launch.rs", "seat-host"),
        ["AC-001", "FR-563"]
    );
    let seat = links.of_spec("seat-host").expect("linked");
    let kept: Vec<(Option<usize>, Role)> = seat[&Some("AC-001".to_string())]
        .iter()
        .map(|place| (place.line, place.role))
        .collect();
    assert_eq!(kept, [(Some(6), Role::Product), (Some(11), Role::Test)]);
}

/// AC-027: a criterion that is gone is told, a word of the language is not a
/// link, and code is not a comment.
#[test]
fn only_what_a_comment_means_is_a_link() {
    let specs = specs();
    let mut links = Links::default();
    links.read_file(
        &specs,
        "web/page.js",
        "// the scheduler starts it\nconst a = \"scheduler FR-040\";\n// launch-resolver FR-099\n// old-window FR-007\n",
    );
    assert_eq!(links.of_spec("scheduler"), None);
    let gone: Vec<(usize, &str)> = links
        .dangling
        .iter()
        .map(|found| (found.line, found.criterion.as_str()))
        .collect();
    assert_eq!(gone, [(3, "FR-099")]);
    links.read_file(&specs, "tools/run.py", "# scheduler FR-040..FR-042\n");
    assert_eq!(criteria(&links, "tools/run.py", "scheduler"), ["FR-040"]);
}

#[test]
fn a_path_tells_code_from_tests_and_the_rest() {
    for product in [
        "crates/gwt/src/scheduler.rs",
        "web/app.js",
        "scripts/run.py",
    ] {
        assert_eq!(role(product), Role::Product, "{product}");
    }
    for test in [
        "crates/gwt/tests/a.rs",
        "crates/gwt/src/scheduler/tests.rs",
        "web/__tests__/a.mjs",
        "src/app.test.ts",
        "pkg/server_test.go",
        "test_layout.py",
    ] {
        assert_eq!(role(test), Role::Test, "{test}");
    }
    for other in [
        "specs/core/a.md",
        "README.md",
        ".github/workflows/lint.yml",
        "Cargo.toml",
        "web/vendor/x.js",
        "logo.svg",
    ] {
        assert_eq!(role(other), Role::Other, "{other}");
    }
}

#[test]
fn a_test_module_ends_where_it_closes() {
    let text = "fn a() {}\n#[cfg(test)]\nuse b::c;\n#[cfg(all(test, unix))]\n#[path = \"x.rs\"]\nmod tests {\n    fn t() {\n    }\n}\n#[cfg(not(test))]\nfn d() {}\n";
    assert_eq!(test_lines("a.rs", text), [2..=3, 4..=9]);
    assert!(test_lines("a.js", text).is_empty());
}
