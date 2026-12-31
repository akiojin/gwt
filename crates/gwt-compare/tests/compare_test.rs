//! Acceptance tests for the spec `compare-results`.

use gwt_compare::{compare, Report, Rules, What};
use serde_json::{json, Value};

fn rules() -> Rules {
    Rules::new().matched_by("issues", "number")
}

fn paths(report: &Report) -> Vec<String> {
    let differences = report.unexplained.iter();
    differences.map(|difference| difference.path()).collect()
}

fn answer() -> Value {
    json!({
        "issues": [
            {"number": 7, "title": "secret plan", "state": "open", "after": [1, 2]},
            {"number": 9, "title": "other", "state": "running", "after": []},
        ],
        "count": 2,
    })
}

#[test]
fn equal_answers_agree() {
    let report = compare(&answer(), &answer(), &rules());
    assert!(report.agrees());
    assert_eq!(report.compared, 10);
}

#[test]
fn nothing_compared_is_no_agreement() {
    assert!(!Report::default().agrees());
}

#[test]
fn every_changed_missing_and_added_value_is_found() {
    let mut new = answer();
    new["count"] = json!("2");
    new["issues"][0]["after"] = json!([1, 3, 4]);
    new["issues"][1].as_object_mut().unwrap().remove("state");
    new["issues"][1]["extra"] = json!(null);
    let report = compare(&answer(), &new, &rules());
    assert!(!report.agrees());
    let found: Vec<_> = report
        .unexplained
        .iter()
        .map(|difference| (difference.path(), difference.what.clone()))
        .collect();
    let expected = [
        ("count", What::Changed(json!(2), json!("2"))),
        ("issues/7/after/1", What::Changed(json!(2), json!(3))),
        ("issues/7/after/2", What::OnlyNew(json!(4))),
        ("issues/9/extra", What::OnlyNew(json!(null))),
        ("issues/9/state", What::OnlyOld(json!("running"))),
    ];
    assert_eq!(found, expected.map(|(path, what)| (path.to_owned(), what)));
}

#[test]
fn items_are_matched_wherever_they_stand() {
    let mut new = answer();
    let issues = new["issues"].as_array_mut().unwrap();
    issues.reverse();
    issues.insert(1, json!({"number": 8}));
    let report = compare(&answer(), &new, &rules());
    assert_eq!(paths(&report), ["issues/8"]);

    // Where the order counts, it is compared among the items both have.
    let ordered = Rules::new().matched_by_in_order("issues", "number");
    let report = compare(&answer(), &new, &ordered);
    assert_eq!(paths(&report), ["issues/8", "issues"]);
    let keys = |keys: [&str; 2]| keys.map(str::to_owned).to_vec();
    assert_eq!(
        report.unexplained[1].what,
        What::Order(keys(["7", "9"]), keys(["9", "7"]))
    );
}

#[test]
fn items_that_cannot_be_matched_are_a_difference() {
    let twice = json!({"issues": [{"number": 1}, {"number": 1}]});
    let without = json!({"issues": [{"title": "x"}]});
    let odd = json!({"issues": [{"number": [1]}]});
    for new in [twice, without, odd] {
        let report = compare(&json!({"issues": []}), &new, &rules());
        assert_eq!(report.unexplained[0].what, What::NoMatch, "{new}");
        assert!(!report.agrees());
    }
}

#[test]
fn a_decided_difference_is_counted_and_covers_only_its_place() {
    let mut new = answer();
    new["issues"][0]["state"] = json!("queued");
    new["issues"][1]["state"] = json!("queued");
    new["issues"][0]["title"] = json!("changed");
    new["issues"][0]["after"] = json!([]);
    let rules = rules()
        .intended("issues/*/state", "states were renamed")
        .intended("issues/7/after", "written by the PM")
        .intended("gone", "never happens");
    let report = compare(&answer(), &new, &rules);
    assert_eq!(paths(&report), ["issues/7/title"]);
    let counts: Vec<_> = report
        .intended
        .iter()
        .map(|(why, count)| (why.as_str(), *count))
        .collect();
    assert_eq!(
        counts,
        [
            ("never happens", 0),
            ("states were renamed", 2),
            ("written by the PM", 2),
        ]
    );
}

#[test]
fn reports_add_up() {
    let rules = rules().intended("count", "counted anew");
    let mut new = answer();
    new["count"] = json!(3);
    let mut all = Report::default();
    all.add(compare(&answer(), &new, &rules));
    all.add(compare(&answer(), &new, &rules));
    assert!(all.agrees());
    assert_eq!((all.compared, all.intended["counted anew"]), (20, 2));
    new["issues"][0]["title"] = json!("x");
    all.add(compare(&answer(), &new, &rules));
    assert!(!all.agrees());
}

#[test]
fn what_is_shown_holds_no_content() {
    let mut new = answer();
    new["issues"][0]["title"] = json!("private");
    new["issues"][1]["title"] = json!("private too");
    new["issues"][1]["after"] = json!([4]);
    let rules = rules().intended("count", "counted anew");
    let shown = compare(&answer(), &new, &rules).to_string();
    assert_eq!(
        shown,
        "9 values compared, 3 differences unexplained\n\
         - issues/*/after/*: 1 only in the new answer\n\
         - issues/*/title: 2 different\n\
         - intended (counted anew): 0\n"
    );

    let old = json!({"folders": {"/home/someone": {"size": 1}}});
    let new = json!({"folders": {"/home/someone": {"size": 2}}});
    let rules = Rules::new().named_by_content("folders");
    let report = compare(&old, &new, &rules);
    assert_eq!(paths(&report), ["folders//home/someone/size"]);
    assert_eq!(report.unexplained[0].place(), "folders/*/size");
}

#[test]
fn long_lists_are_compared_quickly() {
    // Work that grew with the square of the length would not end here.
    let list = |state: &str| {
        let items = (0..100_000).map(|n| json!({"number": n, "state": state}));
        json!({"issues": items.collect::<Vec<_>>()})
    };
    let rules = Rules::new().matched_by_in_order("issues", "number");
    let report = compare(&list("open"), &list("done"), &rules);
    assert_eq!(report.unexplained.len(), 100_000);
}
