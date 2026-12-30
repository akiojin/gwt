//! Two changes of one specification (`specs/core/spec-management.md` FR-063).

use std::collections::BTreeMap;

use gwt_spec_links::{merge, Choice, Merged};
use serde_json::{json, Value};

fn rule(id: &str, text: &str) -> Value {
    json!({ "id": id, "text": text })
}

/// A specification at version 3 with two rules, a line without a number and
/// the newest line of its history first.
fn base() -> Value {
    json!({
        "id": "seat", "title": "席", "area": "core", "version": 3, "revision": 1,
        "status": "current", "depends_on": ["a"], "issues": [1], "supersedes_issues": [],
        "intro": [],
        "sections": [
            { "heading": "目的と対象範囲", "entries": [{ "text": "席を決める。数は設定で変わる。" }] },
            { "heading": "機能要件", "entries": [rule("FR-001", "一。"), rule("FR-002", "二。")] },
            { "heading": "変更履歴", "entries": [{ "version": 3, "revision": 1, "text": "：三。" }] },
        ],
    })
}

fn changed(name: &str, version: u64, change: impl Fn(&mut Value)) -> Value {
    let mut spec = base();
    spec["version"] = json!(version);
    let history = spec["sections"][2]["entries"].as_array_mut().unwrap();
    for version in 4..=version {
        history.insert(
            0,
            json!({ "version": version, "revision": 1, "text": format!("：{name}が直す{version}。") }),
        );
    }
    change(&mut spec);
    spec
}

fn rules(spec: &mut Value) -> &mut Vec<Value> {
    spec["sections"][1]["entries"].as_array_mut().unwrap()
}

fn bring(ours: &Value, shared: &Value, choices: &[(&str, Choice)]) -> Merged {
    let choices: BTreeMap<String, Choice> = choices
        .iter()
        .map(|(key, choice)| (key.to_string(), choice.clone()))
        .collect();
    merge(&base(), ours, shared, &choices).unwrap()
}

fn spec(merged: &Merged) -> Value {
    serde_json::from_str(merged.text.as_ref().expect("nothing left")).unwrap()
}

/// AC-050: different rules, a new one each with the same number, and a version
/// each: all of it stands, once.
#[test]
fn what_one_side_changed_is_taken() {
    let ours = changed("ours", 5, |spec| {
        rules(spec)[0] = rule(
            "FR-001",
            "一を直す。seat FR-003 と other-one FR-003 を見る。",
        );
        rules(spec).push(rule("FR-003", "枝の三。"));
        rules(spec).push(rule("FR-004", "FR-003 の次。"));
        spec["depends_on"] = json!([]);
        spec["issues"] = json!([1, 5]);
    });
    let shared = changed("shared", 4, |spec| {
        rules(spec)[1] = rule("FR-002", "二を直す。");
        rules(spec).push(rule("FR-003", "先に入った三。"));
        spec["issues"] = json!([1, 4]);
        spec["sections"][0]["entries"][0]["text"] =
            json!("席を決める。数は設定で変わる。上限は十。");
    });
    let merged = bring(&ours, &shared, &[]);
    assert_eq!(
        merged.renumbered,
        BTreeMap::from([("FR-003".to_string(), "FR-005".to_string())])
    );
    let spec = spec(&merged);
    assert_eq!(
        (&spec["version"], &spec["revision"]),
        (&json!(6), &json!(1))
    );
    assert_eq!(
        (&spec["depends_on"], &spec["issues"]),
        (&json!([]), &json!([1, 4, 5]))
    );
    assert_eq!(
        spec["sections"][1]["entries"],
        json!([
            json!({ "id": "FR-001", "text": ["一を直す。", "seat FR-005 と other-one FR-003 を見る。"] }),
            rule("FR-002", "二を直す。"),
            rule("FR-003", "先に入った三。"),
            rule("FR-005", "枝の三。"),
            rule("FR-004", "FR-005 の次。"),
        ])
    );
    assert_eq!(
        spec["sections"][0]["entries"][0]["text"],
        json!(["席を決める。", "数は設定で変わる。", "上限は十。"])
    );
    let versions: Vec<u64> = spec["sections"][2]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["version"].as_u64().unwrap())
        .collect();
    assert_eq!(versions, [6, 5, 4, 3]);
}

/// AC-051: the same entry changed on both sides waits for a choice, and
/// nothing is written until there is one.
#[test]
fn what_both_changed_waits_for_a_choice() {
    let ours = changed("ours", 4, |spec| {
        rules(spec)[0] = rule("FR-001", "枝の一。");
        spec["sections"][0]["entries"][0]["text"] = json!("席を決める。数は設定で決まる。");
    });
    let shared = changed("shared", 4, |spec| {
        rules(spec).remove(0);
        spec["sections"][0]["entries"][0]["text"] = json!("席を決める。数は画面で変わる。");
    });
    let merged = bring(&ours, &shared, &[]);
    assert_eq!(merged.text, None);
    let left: Vec<(&str, bool)> = merged
        .left
        .iter()
        .map(|left| (left.key.as_str(), left.shared.is_some()))
        .collect();
    let purpose = "目的と対象範囲: 席を決める。数は設定で変わる。";
    assert_eq!(left, [(purpose, true), ("FR-001", false)]);

    let text = Choice::Text("席を決める。数は設定か画面で変わる。".to_string());
    let merged = bring(&ours, &shared, &[(purpose, text), ("FR-001", Choice::Ours)]);
    let spec = spec(&merged);
    assert_eq!(
        spec["sections"][1]["entries"][0],
        rule("FR-001", "枝の一。")
    );
    assert_eq!(
        spec["sections"][0]["entries"],
        json!([{ "text": ["席を決める。", "数は設定か画面で変わる。"] }])
    );
    assert!(merge(
        &base(),
        &ours,
        &shared,
        &BTreeMap::from([("FR-009".to_string(), Choice::Ours)])
    )
    .is_err());
}

/// A branch that took the shared one in before, under versions of its own,
/// does not bring those lines in a second time.
#[test]
fn a_line_of_the_history_comes_in_once() {
    let shared = changed("先", 4, |_| ());
    let ours = changed("枝", 5, |spec| {
        let history = spec["sections"][2]["entries"].as_array_mut().unwrap();
        history[1]["text"] = shared["sections"][2]["entries"][0]["text"].clone();
    });
    let merged = spec(&bring(&ours, &shared, &[]));
    assert_eq!(merged["version"], 5);
    assert_eq!(
        merged["sections"][2]["entries"],
        ours["sections"][2]["entries"]
    );
}

/// The files a rule is bound to come together, whatever its text does.
#[test]
fn bindings_come_together() {
    let bound = |file: &str| {
        let mut rule = rule("FR-001", "一。");
        rule["impl"] = json!([file]);
        rule
    };
    let ours = changed("枝", 4, |spec| {
        rules(spec)[0] = bound("a.rs");
        rules(spec)[0]["text"] = json!("枝の一。");
    });
    let shared = changed("先", 4, |spec| rules(spec)[0] = bound("b.rs"));
    let merged = spec(&bring(&ours, &shared, &[]));
    let mut wanted = rule("FR-001", "枝の一。");
    wanted["impl"] = json!(["b.rs", "a.rs"]);
    assert_eq!(merged["sections"][1]["entries"][0], wanted);
}

/// The same change on both sides, and one that only raised a revision.
#[test]
fn an_equal_change_is_one() {
    let same = |spec: &mut Value| rules(spec)[0] = rule("FR-001", "同じ。");
    let merged = bring(&changed("枝", 4, same), &changed("先", 4, same), &[]);
    assert_eq!(merged.left, []);
    assert_eq!(
        spec(&merged)["sections"][1]["entries"][0],
        rule("FR-001", "同じ。")
    );

    let edited = changed("枝", 3, |spec| {
        spec["revision"] = json!(2);
        let line = json!({ "version": 3, "revision": 2, "text": "：字を直す。" });
        spec["sections"][2]["entries"]
            .as_array_mut()
            .unwrap()
            .insert(0, line);
    });
    let merged = bring(&edited, &changed("先", 4, |_| ()), &[]);
    assert_eq!((merged.version, merged.revision), (4, 2));
    assert_eq!(bring(&base(), &changed("先", 4, |_| ()), &[]).version, 4);
}
