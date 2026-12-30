//! A specification read and changed by its rules
//! (`specs/core/spec-management.md` FR-061, FR-062).

use gwt_spec_links::{create, edit, find, outline, read, Change, HeaderChange, Note};
use serde_json::{json, Value};

const SAMPLE: &str = include_str!("../../../scripts/fixtures/spec-file/sample.json");

fn changes(list: Value) -> Vec<Change> {
    serde_json::from_value(list).unwrap()
}

fn note(text: &str) -> Note {
    Note {
        text: text.to_string(),
        date: "2026-12-30".to_string(),
        editorial: false,
        shared: None,
    }
}

fn made(list: Value) -> Value {
    let header = HeaderChange {
        title: Some("席".to_string()),
        ..HeaderChange::default()
    };
    let made = create(
        "core",
        "seat",
        &header,
        &changes(list),
        "2026-12-01",
        "根拠は #1。",
    );
    serde_json::from_str(&made.unwrap().text).unwrap()
}

fn seat() -> Value {
    made(json!([
        { "section": "目的と対象範囲", "text": "席を決める。" },
        { "section": "機能要件", "text": "席は1つ。" },
        { "section": "機能要件", "text": "席は消えない。上限は十。", "title": "残る" },
        { "section": "受け入れ基準", "text": "席が1つ出る（検証方法：試験）。（FR-001）" },
        { "section": "用語", "text": "**席**：座る所" },
    ]))
}

fn edited(spec: &Value, list: Value, note: &Note) -> Result<Value, String> {
    let edited = edit(spec, &HeaderChange::default(), &changes(list), note)?;
    Ok(serde_json::from_str(&edited.text).unwrap())
}

/// AC-048: a rule gets the next number, also behind a retired one, and what is
/// written has the one form.
#[test]
fn a_rule_is_added_and_changed_by_its_number() {
    let spec = seat();
    let list = json!([
        { "id": "FR-002", "status": "retired", "replaced_by": ["FR-003"] },
        { "section": "機能要件", "text": "席は残る。" },
        { "id": "FR-001", "find": "1つ", "replace": "2つ" },
        { "section": "用語", "find": "座る所", "text": "**席**：担当の場所" },
        { "section": "用語", "kind": "group", "text": "ほか" },
    ]);
    let done = edit(
        &spec,
        &HeaderChange::default(),
        &changes(list),
        &note("席を2つにする。"),
    );
    let done = done.unwrap();
    assert_eq!(done.added, ["FR-003"]);
    assert_eq!((done.version, done.revision), (2, 1));
    let spec: Value = serde_json::from_str(&done.text).unwrap();
    let rules = read(&spec, &["FR-001".into(), "FR-002".into()], &["用語".into()]).unwrap();
    let texts: Vec<&str> = rules
        .iter()
        .map(|entry| {
            let keys = ["text", "item", "group"];
            keys.iter().find_map(|key| entry[*key].as_str()).unwrap()
        })
        .collect();
    assert_eq!(
        texts,
        [
            "**席**：担当の場所",
            "ほか",
            "席は2つ。",
            "席は消えない。上限は十。"
        ]
    );
    assert_eq!(rules[3]["replaced_by"], json!(["FR-003"]));
    assert_eq!(
        spec["sections"][8]["entries"][1]["text"],
        json!(["（2026-12-30）：意味変更。", "席を2つにする。"])
    );
}

/// AC-048: what would lose or cover a rule is refused, with the reason.
#[test]
fn what_would_lose_a_rule_is_refused() {
    let spec = seat();
    for (list, reason) in [
        (
            json!([{ "id": "FR-001", "remove": true }]),
            "stays where it is",
        ),
        (
            json!([{ "id": "FR-009", "text": "九。" }]),
            "there is no FR-009",
        ),
        (json!([{ "id": "FR-001", "text": " " }]), "would be empty"),
        (
            json!([{ "id": "FR-002", "find": "。", "replace": "" }]),
            "2 times",
        ),
        (json!([{ "id": "FR-001", "status": "gone" }]), "no status"),
        (
            json!([{ "section": "ない", "text": "一。" }]),
            "there is no heading",
        ),
        (
            json!([{ "section": "変更履歴", "text": "一。" }]),
            "from `note`",
        ),
        (
            json!([{ "id": "FR-001", "text": "席は1つ。" }]),
            "nothing changes",
        ),
    ] {
        let error = edited(&spec, list, &note("直す。")).unwrap_err();
        assert!(error.contains(reason), "{error}");
    }
    assert!(edited(
        &spec,
        json!([{ "id": "FR-001", "text": "一。" }]),
        &note(" ")
    )
    .is_err());
}

/// A number that an older file has twice is told apart by its words.
#[test]
fn one_of_two_with_a_number_is_named_by_its_words() {
    let mut spec = seat();
    let rules = spec["sections"][4]["entries"].as_array_mut().unwrap();
    rules[1]["id"] = json!("FR-001");
    let whole = json!([{ "id": "FR-001", "text": "一。" }]);
    let error = edited(&spec, whole, &note("直す。")).unwrap_err();
    assert!(error.contains("more than once"), "{error}");
    let part = json!([{ "id": "FR-001", "find": "十", "replace": "九" }]);
    let done = edited(&spec, part, &note("直す。")).unwrap();
    let rules = &done["sections"][4]["entries"];
    assert_eq!(rules[0]["text"], "席は1つ。");
    assert_eq!(rules[1]["text"], json!(["席は消えない。", "上限は九。"]));
}

/// AC-048: a branch goes above the shared version once, and a change of words
/// raises the revision alone.
#[test]
fn a_branch_raises_the_version_once() {
    let change = |text: &str| json!([{ "id": "FR-001", "text": text }]);
    let shared = Note {
        shared: Some((1, 1)),
        ..note("一。")
    };
    let words = Note {
        editorial: true,
        ..shared.clone()
    };
    let numbers = |spec: &Value| (spec["version"].clone(), spec["revision"].clone());
    let history = |spec: &Value| spec["sections"][8]["entries"].as_array().unwrap().len();

    let one = edited(&seat(), change("あ。"), &words).unwrap();
    assert_eq!((numbers(&one), history(&one)), ((json!(1), json!(2)), 2));
    let two = edited(&one, change("い。"), &shared).unwrap();
    assert_eq!((numbers(&two), history(&two)), ((json!(2), json!(1)), 2));
    let three = edited(&two, change("う。"), &shared).unwrap();
    assert_eq!(
        (numbers(&three), history(&three)),
        ((json!(2), json!(1)), 2)
    );
}

/// FR-027: the files a rule is bound to change no version.
#[test]
fn a_binding_leaves_the_version() {
    let list = json!([{ "id": "FR-001", "impl": ["src/seat.rs"] }]);
    let bound = edited(&seat(), list, &note("")).unwrap();
    assert_eq!(bound["version"], 1);
    assert_eq!(
        bound["sections"][4]["entries"][0]["impl"],
        json!(["src/seat.rs"])
    );
}

#[test]
fn a_rule_is_found_by_its_words() {
    let sample: Value = serde_json::from_str(SAMPLE).unwrap();
    let outline = outline(&sample);
    assert_eq!(outline["id"], "sample");
    assert!(outline["sections"].to_string().contains("FR-006 [retired]"));
    let found = find(&seat(), &["席は".into(), "上限".into()]);
    assert_eq!(found.len(), 1);
    assert_eq!(
        (&found[0]["id"], &found[0]["heading"]),
        (&json!("FR-002"), &json!("機能要件"))
    );
    assert!(read(&seat(), &["FR-077".into()], &[])
        .unwrap_err()
        .contains("FR-077"));
}
