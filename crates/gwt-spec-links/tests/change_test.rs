//! spec-management FR-044 to FR-046, AC-028 to AC-031.

use gwt_spec_links::{
    change::{judge, ChangedFile, Report},
    is_reason, named_in_prose, parse, Corpus, Links, Specs, Statement,
};

const RESOLVER: &str = "---\nid: launch-resolver\ntitle: 起動解決\nversion: 1\nstatus: current\nissues: []\n---\n\n## 目的と対象範囲\n\n担当の起動で、実行環境とモデルを決める。割当の持ち主を1つにする。\n\n## 機能要件\n\n- **FR-001**: 実行環境の並びは使う人が決める。\n- **FR-002**: 並びの順に見て、始められる所で始める。\n";
const LAUNCH: &str = "/// launch-resolver FR-001\nfn order() {\n    first();\n}\n\n#[cfg(test)]\nmod tests {\n    fn t() {}\n}\n";

fn product(before: &str, after: &str, lines: &[usize]) -> ChangedFile {
    ChangedFile {
        path: "src/launch.rs".to_string(),
        before: Some(before.to_string()),
        after: Some(after.to_string()),
        removed: lines.to_vec(),
        added: lines.to_vec(),
    }
}

fn changed_spec(id: &str, before: Option<&str>, after: &str) -> ChangedFile {
    ChangedFile {
        path: format!("specs/monitor/{id}.md"),
        before: before.map(str::to_string),
        after: Some(after.to_string()),
        ..ChangedFile::default()
    }
}

/// Judges `files` in a project that has the one specification and one file.
fn told(files: &[ChangedFile], text: &str) -> Report {
    let mut read = vec![(
        "specs/monitor/launch-resolver.md".to_string(),
        RESOLVER.to_string(),
    )];
    for file in files.iter().filter(|file| file.path.starts_with("specs/")) {
        read.retain(|(path, _)| *path != file.path);
        read.push((file.path.clone(), file.after.clone().unwrap_or_default()));
    }
    let specs: Vec<_> = read
        .iter()
        .filter_map(|(path, text)| Some((parse(path, text)?, text.as_str())))
        .collect();
    let corpus = Corpus::new(specs.iter().map(|(spec, text)| (spec, *text)));
    let specs = Specs::new(specs.into_iter().map(|(spec, _)| spec));
    let mut links = Links::default();
    let launch = files.iter().find(|file| file.path == "src/launch.rs");
    let launch = launch
        .and_then(|file| file.after.as_deref())
        .unwrap_or(LAUNCH);
    links.read_file(&specs, "src/launch.rs", launch);
    let named = named_in_prose(text, &specs.ids());
    judge(
        files,
        Statement::parse(text),
        named,
        &specs,
        &links,
        &corpus,
    )
}

/// AC-028: the product changes, and neither a specification nor a statement
/// comes with it.
#[test]
fn a_product_change_has_to_say_what_it_means_for_the_specifications() {
    let after = LAUNCH.replace("first", "second");
    let change = [product(LAUNCH, &after, &[3])];

    let report = told(&change, "fix: another order");
    assert!(report.is_untied());
    assert_eq!(report.product, ["src/launch.rs"]);
    assert_eq!(report.candidates[0].spec, "launch-resolver");
    assert!(report.candidates[0].criteria.contains("FR-001"));

    for said in [
        "- `Spec: specs/monitor/launch-resolver.md FR-001`",
        "**Spec unchanged:** 名前を直しただけで、動きは同じ",
    ] {
        assert!(!told(&change, said).is_untied(), "{said}");
    }
    let restated = RESOLVER.replace("使う人が決める", "PM が決める");
    let both = [
        change[0].clone(),
        changed_spec("launch-resolver", Some(RESOLVER), &restated),
    ];
    assert!(!told(&both, "").is_untied());
}

/// AC-038: a sentence answers when it names a criterion there is, of a
/// specification the changed code is under. Anything less does not.
#[test]
fn a_sentence_that_names_the_criterion_answers_too() {
    let after = LAUNCH.replace("first", "second");
    let change = [product(LAUNCH, &after, &[3])];
    let said = "仕様（launch-resolver FR-001・FR-002）は元からこの動きを求めていて、変えていない。";
    let report = told(&change, said);
    assert!(!report.is_untied());
    assert_eq!(report.named["launch-resolver"].len(), 2);

    for open in [
        "launch-resolver の仕様は変えていない",
        "仕様（launch-resolver FR-009）に合わせる",
        "仕様（FR-001）に合わせる",
        "launch-resolver の話。\nFR-001 に合わせる",
        "```\nlaunch-resolver FR-001\n```",
    ] {
        assert!(told(&change, open).is_untied(), "{open}");
    }
    // The code that changes is under no specification the text names.
    let bare = "fn order() {\n    first();\n}\n";
    let elsewhere = [product(bare, &bare.replace("first", "second"), &[2])];
    assert!(told(&elsewhere, said).is_untied());
}

/// AC-028: a blank that was filled in is no reason, and neither is a
/// specification that does not exist.
#[test]
fn an_empty_statement_is_none() {
    let after = LAUNCH.replace("first", "second");
    let change = [product(LAUNCH, &after, &[3])];
    assert!(told(&change, "Spec unchanged: n/a").is_untied());
    let report = told(&change, "Spec: specs/monitor/launch-solver.md FR-001");
    assert!(report.is_untied());
    assert_eq!(report.unknown, ["launch-solver"]);
    assert!(!is_reason("なし"));
    assert!(!is_reason("{the reason, in a sentence}"));
    assert!(Statement::parse("The Spec: see specs/a/b.md").is_empty());
}

/// AC-028: a title of a kind that alters nothing says so itself.
#[test]
fn the_kind_of_a_pull_request_can_say_it() {
    for still in ["refactor(gui): move the rows", "test: wait for the event"] {
        assert!(Statement::of_pull_request(still).unchanged.is_some());
    }
    for open in [
        "fix(gui): keep the row",
        "feat: a new row",
        "perf: read once",
    ] {
        assert!(Statement::of_pull_request(open).is_empty());
    }
}

/// AC-029: tests, comments and other files are no change of the product.
#[test]
fn what_the_program_does_not_do_needs_no_statement() {
    let test = LAUNCH.replace("fn t()", "fn u()");
    let comment = LAUNCH.replace("FR-001", "FR-002");
    let other = ChangedFile {
        path: "tests/launch.rs".to_string(),
        after: Some("fn a() {}\n".to_string()),
        added: vec![1],
        ..ChangedFile::default()
    };
    for change in [
        product(LAUNCH, &test, &[8]),
        product(LAUNCH, &comment, &[1]),
        other,
    ] {
        assert!(!told(&[change], "").is_untied());
    }
}

/// AC-030: the words of a criterion change, and the code that names it does
/// not. A new comment that names a missing criterion is told as well.
#[test]
fn the_other_side_of_a_link_is_told() {
    let after = RESOLVER.replace("使う人が決める", "PM が決める");
    let report = told(
        &[changed_spec("launch-resolver", Some(RESOLVER), &after)],
        "",
    );
    assert_eq!(report.restated.len(), 1);
    assert_eq!(report.restated[0].criterion, "FR-001");
    assert_eq!(report.restated[0].places[0].path, "src/launch.rs");

    let gone = LAUNCH.replace("FR-001", "FR-017");
    let report = told(&[product(LAUNCH, &gone, &[1])], "");
    assert_eq!(report.dangling[0].criterion, "FR-017");
    assert!(!report.is_clean());
}

/// AC-031: a new specification near an old one names it, or is told. Modelled
/// on two specifications of gwt that were closed in favour of an older one.
#[test]
fn a_new_specification_names_the_one_it_is_near() {
    let near = "---\nid: launch-choice\ntitle: 起動の解決（実行環境とモデル）\nversion: 1\nstatus: current\nissues: []\n---\n\n## 目的と対象範囲\n\n担当の起動で使う実行環境とモデルを決める。\n\n## 機能要件\n\n- **FR-001**: 実行環境の並びの順に始める。\n";
    let report = told(&[changed_spec("launch-choice", None, near)], "");
    assert_eq!(report.similar.len(), 1);
    assert_eq!(report.similar[0].1[0].id, "launch-resolver");

    let explained = near.replace(
        "## 機能要件",
        "並びそのものは launch-resolver が持つ。\n\n## 機能要件",
    );
    assert!(told(&[changed_spec("launch-choice", None, &explained)], "").is_clean());

    let far = "---\nid: theme\ntitle: 配色の切り替え\nversion: 1\nstatus: current\nissues: []\n---\n\n## 目的と対象範囲\n\n画面の明るい配色と暗い配色を、使う人が選ぶ。\n";
    assert!(told(&[changed_spec("theme", None, far)], "").is_clean());
}
