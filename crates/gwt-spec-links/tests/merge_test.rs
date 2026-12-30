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

/// Only what the branch wrote means its new rule. The same number behind the
/// name of another specification stays, and what may be either is told.
#[test]
fn a_number_of_another_specification_stays() {
    let mut start = base();
    rules(&mut start)[0] = rule("FR-001", "pm-agent の FR-003 に従う。");
    let mut ours = start.clone();
    ours["version"] = json!(4);
    rules(&mut ours).push(rule("FR-003", "枝の三つ目。"));
    rules(&mut ours).push(rule(
        "FR-004",
        "`pm-agent`（FR-003）と FR-003/FR-004 と FR-003.",
    ));
    let mut shared = start.clone();
    shared["version"] = json!(4);
    rules(&mut shared).push(rule("FR-003", "先に入った。"));
    let merged = merge(&start, &ours, &shared, &BTreeMap::new()).unwrap();
    assert_eq!(merged.doubtful, ["`pm-agent`（FR-003"]);
    let mut spec = spec(&merged);
    let text = |rule: &Value| rule["text"].as_str().unwrap().to_string();
    assert_eq!(text(&rules(&mut spec)[0]), "pm-agent の FR-003 に従う。");
    assert_eq!(rules(&mut spec)[3]["id"], "FR-005");
    assert_eq!(
        text(&rules(&mut spec)[4]),
        "`pm-agent`（FR-003）と FR-005/FR-004 と FR-005."
    );
}

/// A text chosen for a rule does not bring it back when a side retired it.
#[test]
fn a_chosen_text_keeps_what_else_a_side_changed() {
    let ours = changed("ours", 4, |spec| {
        rules(spec)[0] = json!({ "id": "FR-001", "title": "題", "text": "一を直す。" });
    });
    let shared = changed("shared", 4, |spec| {
        rules(spec)[0] = json!({ "id": "FR-001", "status": "retired", "replaced_by": ["FR-002"], "text": "一。" });
    });
    let choice = ("FR-001", Choice::Text("両方の文。".to_string()));
    let mut spec = spec(&bring(&ours, &shared, &[choice]));
    assert_eq!(
        rules(&mut spec)[0],
        json!({ "id": "FR-001", "title": "題", "status": "retired", "replaced_by": ["FR-002"], "text": "両方の文。" })
    );
}

/// Two tables begin with the same line: each is chosen on its own.
#[test]
fn entries_that_begin_alike_are_chosen_one_by_one() {
    let table = |row: &str, value: &str| json!({ "text": format!("| 名前 | 値 |\n| --- | --- |\n| {row} | {value} |") });
    let with = |value: &str| {
        let mut spec = base();
        spec["sections"][0]["entries"] = json!([
            table("席の幅と高さ", value),
            table("通知の時刻と間隔", value)
        ]);
        spec
    };
    let merged = |choices: &BTreeMap<String, Choice>| {
        merge(&with("一"), &with("二"), &with("三"), choices).unwrap()
    };
    let left = merged(&BTreeMap::new()).left;
    assert_eq!(left.len(), 2);
    assert_ne!(left[0].key, left[1].key);
    let choices = BTreeMap::from([(left[0].key.clone(), Choice::Ours)]);
    assert_eq!(merged(&choices).left, left[1..]);
}

/// A new rule that reached the shared branch and was changed after that is one
/// rule, and not two with two numbers.
#[test]
fn a_rule_that_landed_and_changed_is_one() {
    let ours = changed("ours", 5, |spec| {
        rules(spec).push(rule("FR-003", "席は十まで置ける。空いた席は消す。"));
    });
    let shared = changed("ours", 4, |spec| {
        rules(spec).push(rule("FR-003", "席は十まで置ける。空いた席は残す。"));
    });
    let merged = bring(&ours, &shared, &[]);
    assert!(merged.renumbered.is_empty());
    assert_eq!(merged.left[0].key, "FR-003");
}

/// A number in one word with the name of a specification is one of that, and
/// the files a rule is bound to are not renamed.
#[test]
fn a_path_is_not_renamed() {
    let new =
        |text: &str, version| changed("a", version, |spec| rules(spec).push(rule("FR-003", text)));
    let mut ours = new("pm-agent/FR-003 と alpha/FR-003 に従う枝の決まり。", 4);
    rules(&mut ours)[2]["verify"] = json!(["tests/FR-003/run.rs"]);
    let shared = new("先に入った。", 4);
    let mut spec = spec(&bring(&ours, &shared, &[]));
    let moved = &rules(&mut spec)[3];
    assert_eq!(moved["id"], "FR-004");
    assert_eq!(
        moved["text"],
        "pm-agent/FR-003 と alpha/FR-004 に従う枝の決まり。"
    );
    assert_eq!(moved["verify"], json!(["tests/FR-003/run.rs"]));
}

/// A rule that one side moved to another heading and the other changed stands
/// once, where it was moved to.
#[test]
fn a_rule_that_moved_and_changed_stands_once() {
    let to_the_end = |spec: &mut Value| {
        let moved = rules(spec).remove(0);
        let last = json!({ "heading": "非機能要件", "entries": [moved] });
        spec["sections"].as_array_mut().unwrap().push(last);
    };
    let moved = changed("moved", 4, to_the_end);
    let reworded = changed("reworded", 4, |spec| {
        rules(spec)[0] = rule("FR-001", "一を直す。")
    });
    for (ours, shared) in [(&moved, &reworded), (&reworded, &moved)] {
        let mut spec = spec(&bring(ours, shared, &[]));
        assert_eq!(rules(&mut spec).len(), 1);
        let last = spec["sections"].as_array().unwrap().last().unwrap();
        assert_eq!(last["heading"], "非機能要件");
        assert_eq!(last["entries"], json!([rule("FR-001", "一を直す。")]));
    }
}

/// Two sections with one heading are not brought together: the second would be
/// lost.
#[test]
fn a_heading_that_is_there_twice_is_refused() {
    let twice = changed("twice", 4, |spec| {
        let again = json!({ "heading": "機能要件", "entries": [{ "text": "二つ目の中身。" }] });
        spec["sections"].as_array_mut().unwrap().push(again);
    });
    let error = merge(&base(), &changed("a", 4, |_| ()), &twice, &BTreeMap::new()).unwrap_err();
    assert!(
        error.contains("機能要件") && error.contains("shared"),
        "{error}"
    );
}
