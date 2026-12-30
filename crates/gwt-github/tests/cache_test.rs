//! Contract tests for the `cache` module (SPEC-12 tdd.md Layer 6).

use std::{
    collections::BTreeMap,
    fs,
    sync::{Arc, Barrier},
    time::Duration,
};

use gwt_github::{
    body::{SectionLocation, SectionsIndex, SpecBody, SpecMeta},
    cache::{Cache, CacheEntry, ValidatedCacheEntry, ValidationReceiptRenewal},
    client::{CommentId, CommentSnapshot, IssueNumber, IssueSnapshot, IssueState, UpdatedAt},
    sections::SectionName,
};
use tempfile::TempDir;

fn n(s: &str) -> SectionName {
    SectionName(s.to_string())
}

fn mk_body_with_spec_and_tasks_in_body(spec: &str, tasks: &str) -> String {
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

fn mk_snapshot(number: u64, body: String) -> IssueSnapshot {
    IssueSnapshot {
        author_login: None,
        number: IssueNumber(number),
        title: format!("Spec {}", number),
        body,
        labels: vec!["design".to_string(), "category-review".to_string()],
        state: IssueState::Open,
        updated_at: UpdatedAt::new("t1"),
        comments: Vec::new(),
    }
}

#[test]
fn cache_revision_changes_only_with_persisted_content() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    assert_eq!(cache.revision().unwrap(), "");
    let mut snapshot = mk_snapshot(42, "body".into());
    cache.write_snapshot(&snapshot).unwrap();
    let initial = cache.revision().unwrap();
    assert!(!initial.is_empty());
    cache.write_snapshot_with_receipt(&snapshot).unwrap();
    assert_eq!(cache.revision().unwrap(), initial);
    snapshot.body = "changed body".into();
    let generation = cache.current_generation(snapshot.number).unwrap();
    cache
        .write_snapshot_if_generation(&snapshot, generation.as_ref())
        .unwrap();
    let changed = cache.revision().unwrap();
    assert_ne!(changed, initial);
    cache
        .apply_labels(snapshot.number, vec!["category-done".into()])
        .unwrap();
    let phase = cache.revision().unwrap();
    assert_ne!(phase, changed);
    cache
        .apply_labels(snapshot.number, vec!["category-done".into()])
        .unwrap();
    assert_eq!(cache.revision().unwrap(), phase);
    // The probe reads only the marker, even when a full entry is unreadable.
    fs::remove_file(tmp.path().join("42/body.md")).unwrap();
    assert_eq!(cache.revision().unwrap(), phase);
}

// RED-50: write_snapshot creates per-issue directory and files
#[test]
fn red_50_write_snapshot_creates_directory_layout() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let body = mk_body_with_spec_and_tasks_in_body("SPEC BODY", "- [ ] T-001");
    let snapshot = mk_snapshot(42, body);

    cache.write_snapshot(&snapshot).unwrap();

    let issue_dir = tmp.path().join("42");
    assert!(issue_dir.is_dir(), "issue dir should exist");
    assert!(issue_dir.join("body.md").is_file());
    assert!(issue_dir.join("meta.json").is_file());
    assert!(issue_dir.join("sections/spec.md").is_file());
    assert!(issue_dir.join("sections/tasks.md").is_file());
}

// RED-51: written body.md is byte-identical to the snapshot body
#[test]
fn red_51_body_md_is_verbatim() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let body = mk_body_with_spec_and_tasks_in_body("alpha", "beta");
    let snapshot = mk_snapshot(7, body.clone());

    cache.write_snapshot(&snapshot).unwrap();

    let written = fs::read_to_string(tmp.path().join("7/body.md")).unwrap();
    assert_eq!(written, body);
}

// RED-52: sections/*.md files contain the parsed section content (no markers)
#[test]
fn red_52_section_files_contain_parsed_content_only() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let body = mk_body_with_spec_and_tasks_in_body("spec body", "tasks body");
    let snapshot = mk_snapshot(3, body);

    cache.write_snapshot(&snapshot).unwrap();

    let spec_txt = fs::read_to_string(tmp.path().join("3/sections/spec.md")).unwrap();
    let tasks_txt = fs::read_to_string(tmp.path().join("3/sections/tasks.md")).unwrap();
    assert_eq!(spec_txt, "spec body");
    assert_eq!(tasks_txt, "tasks body");
}

// RED-53: meta.json round-trips updated_at / number / labels / state / title
#[test]
fn red_53_meta_json_round_trips() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let body = mk_body_with_spec_and_tasks_in_body("a", "b");
    let mut snapshot = mk_snapshot(99, body);
    snapshot.author_login = Some("OriginalCreator".to_string());
    snapshot.updated_at = UpdatedAt::new("2026-04-08T12:34:56Z");
    snapshot.state = IssueState::Closed;

    cache.write_snapshot(&snapshot).unwrap();

    let entry = cache.load_entry(IssueNumber(99)).unwrap();
    assert_eq!(entry.snapshot.number, IssueNumber(99));
    assert_eq!(entry.snapshot.author_login, snapshot.author_login);
    assert_eq!(
        entry.snapshot.updated_at,
        UpdatedAt::new("2026-04-08T12:34:56Z")
    );
    assert_eq!(entry.snapshot.state, IssueState::Closed);
    assert_eq!(entry.snapshot.labels, vec!["design", "category-review"]);

    let meta_path = tmp.path().join("99/meta.json");
    let mut legacy: serde_json::Value =
        serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    legacy.as_object_mut().unwrap().remove("author_login");
    fs::write(meta_path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    assert!(cache
        .load_entry(IssueNumber(99))
        .unwrap()
        .snapshot
        .author_login
        .is_none());
}

// RED-54: read_section returns the current cache for a body-resident section
#[test]
fn red_54_read_section_from_body() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let body = mk_body_with_spec_and_tasks_in_body("spec content", "tasks content");
    cache.write_snapshot(&mk_snapshot(10, body)).unwrap();

    let content = cache
        .read_section(IssueNumber(10), &n("spec"))
        .unwrap()
        .unwrap();
    assert_eq!(content, "spec content");
}

// RED-55: load_entry for an unknown issue returns None
#[test]
fn red_55_load_unknown_issue_returns_none() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    assert!(cache.load_entry(IssueNumber(9999)).is_none());
}

// RED-56: subsequent writes replace the prior body.md atomically (no stray tmp files)
#[test]
fn red_56_subsequent_write_replaces_body() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let body_v1 = mk_body_with_spec_and_tasks_in_body("v1", "t1");
    let body_v2 = mk_body_with_spec_and_tasks_in_body("v2", "t2");
    cache.write_snapshot(&mk_snapshot(1, body_v1)).unwrap();
    cache
        .write_snapshot(&mk_snapshot(1, body_v2.clone()))
        .unwrap();

    let written = fs::read_to_string(tmp.path().join("1/body.md")).unwrap();
    assert_eq!(written, body_v2);
    // No stray .tmp files left behind.
    for entry in fs::read_dir(tmp.path().join("1")).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        assert!(!name.ends_with(".tmp"), "stray tmp file found: {}", name);
    }
}

#[test]
fn issue_snapshot_write_invalidates_existing_validation_sidecar() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let first = mk_snapshot(42, mk_body_with_spec_and_tasks_in_body("v1", "t1"));
    cache.write_snapshot(&first).unwrap();
    let receipt = tmp.path().join("42/issue-validation.json");
    fs::write(
        &receipt,
        r#"{"version":1,"generation":"old","validated_at":"now"}"#,
    )
    .unwrap();

    let second = mk_snapshot(42, mk_body_with_spec_and_tasks_in_body("v2", "t2"));
    cache.write_snapshot(&second).unwrap();

    assert!(
        !receipt.exists(),
        "ordinary cache writes must invalidate full-validation proof"
    );
}

#[test]
fn matching_validation_receipt_marks_snapshot_fresh() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let snapshot = mk_snapshot(42, mk_body_with_spec_and_tasks_in_body("spec", "tasks"));
    cache.write_snapshot(&snapshot).unwrap();

    assert!(cache
        .renew_validation_receipt_if_current(&snapshot)
        .unwrap()
        .renewed());

    match cache
        .load_validated_entry(snapshot.number, Duration::from_secs(60))
        .unwrap()
    {
        ValidatedCacheEntry::Fresh(entry) => assert_eq!(entry.entry.snapshot, snapshot),
        other => panic!("expected fresh validated entry, got {other:?}"),
    }
}

#[test]
fn validation_receipt_is_bound_to_the_snapshot_contents() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let snapshot = mk_snapshot(42, mk_body_with_spec_and_tasks_in_body("spec", "tasks"));
    cache.write_snapshot(&snapshot).unwrap();
    assert!(cache
        .renew_validation_receipt_if_current(&snapshot)
        .unwrap()
        .renewed());

    let mut changed_author = snapshot.clone();
    changed_author.author_login = Some("different-creator".into());
    assert_eq!(
        cache
            .renew_validation_receipt_if_current(&changed_author)
            .unwrap(),
        ValidationReceiptRenewal::SnapshotMismatch
    );

    let mut replacement = snapshot.clone();
    replacement.body = "concurrent replacement".to_string();
    cache.write_snapshot(&replacement).unwrap();

    match cache
        .load_validated_entry(snapshot.number, Duration::from_secs(60))
        .unwrap()
    {
        ValidatedCacheEntry::Unvalidated(entry) => {
            assert_eq!(entry.entry.snapshot.body, "concurrent replacement")
        }
        other => panic!("mismatched receipt must be unvalidated, got {other:?}"),
    }
}

#[test]
fn failed_snapshot_write_leaves_validation_receipt_absent() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let first = mk_snapshot(42, mk_body_with_spec_and_tasks_in_body("v1", "t1"));
    cache.write_snapshot(&first).unwrap();
    assert!(cache
        .renew_validation_receipt_if_current(&first)
        .unwrap()
        .renewed());
    let receipt = cache.validation_receipt_path(first.number);

    fs::remove_file(tmp.path().join("42/body.md")).unwrap();
    fs::create_dir(tmp.path().join("42/body.md")).unwrap();
    let second = mk_snapshot(42, mk_body_with_spec_and_tasks_in_body("v2", "t2"));

    assert!(cache.write_snapshot(&second).is_err());
    assert!(
        !receipt.exists(),
        "failed or partial writes must never retain validation proof"
    );
}

#[test]
fn identical_snapshot_commits_rotate_generation_and_invalidate_receipt() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let snapshot = mk_snapshot(42, mk_body_with_spec_and_tasks_in_body("spec", "tasks"));
    cache.write_snapshot(&snapshot).unwrap();
    let first = cache.current_generation(snapshot.number).unwrap().unwrap();
    assert!(cache
        .renew_validation_receipt_if_generation(&snapshot, Some(&first))
        .unwrap()
        .renewed());

    cache.write_snapshot(&snapshot).unwrap();
    let second = cache.current_generation(snapshot.number).unwrap().unwrap();

    assert_ne!(first, second, "every cache commit needs an ABA-safe UUID");
    assert!(!cache.validation_receipt_path(snapshot.number).exists());
}

#[test]
fn stale_generation_cannot_overwrite_a_newer_cache_commit() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let first = mk_snapshot(42, mk_body_with_spec_and_tasks_in_body("first", "tasks"));
    cache.write_snapshot(&first).unwrap();
    let stale_generation = cache.current_generation(first.number).unwrap().unwrap();

    let newer = mk_snapshot(42, mk_body_with_spec_and_tasks_in_body("newer", "tasks"));
    cache.write_snapshot(&newer).unwrap();
    let delayed = mk_snapshot(42, mk_body_with_spec_and_tasks_in_body("delayed", "tasks"));

    assert!(cache
        .write_snapshot_if_generation(&delayed, Some(&stale_generation))
        .unwrap()
        .is_none());
    assert_eq!(cache.load_entry(first.number).unwrap().snapshot, newer);
}

#[test]
fn simultaneous_generation_cas_allows_exactly_one_writer() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let initial = mk_snapshot(42, mk_body_with_spec_and_tasks_in_body("initial", "tasks"));
    cache.write_snapshot(&initial).unwrap();
    let generation = cache.current_generation(initial.number).unwrap().unwrap();
    let barrier = Arc::new(Barrier::new(3));

    let handles: Vec<_> = ["writer-a", "writer-b"]
        .into_iter()
        .map(|body| {
            let cache = cache.clone();
            let generation = generation.clone();
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                let snapshot = mk_snapshot(42, mk_body_with_spec_and_tasks_in_body(body, "tasks"));
                barrier.wait();
                cache
                    .write_snapshot_if_generation(&snapshot, Some(&generation))
                    .unwrap()
            })
        })
        .collect();
    barrier.wait();
    let committed = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .filter(Option::is_some)
        .count();

    assert_eq!(committed, 1, "generation CAS must select one writer");
}

#[test]
fn validation_publication_rejects_a_changed_generation() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let first = mk_snapshot(42, mk_body_with_spec_and_tasks_in_body("first", "tasks"));
    cache.write_snapshot(&first).unwrap();
    let stale_generation = cache.current_generation(first.number).unwrap().unwrap();
    let newer = mk_snapshot(42, mk_body_with_spec_and_tasks_in_body("newer", "tasks"));
    cache.write_snapshot(&newer).unwrap();

    assert!(!cache
        .renew_validation_receipt_if_generation(&first, Some(&stale_generation))
        .unwrap()
        .renewed());
    assert!(!cache.validation_receipt_path(first.number).exists());
}

#[test]
fn validation_publication_rejects_mixed_files_with_the_old_generation() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let expected = mk_snapshot(42, mk_body_with_spec_and_tasks_in_body("expected", "tasks"));
    cache.write_snapshot(&expected).unwrap();
    let generation = cache.current_generation(expected.number).unwrap().unwrap();

    // Model a failed multi-file writer: body.md changed, but meta.json never
    // published a new generation. A NotModified probe must keep using the
    // pre-probe snapshot instead of reloading and blessing these mixed files.
    fs::write(tmp.path().join("42/body.md"), "partial writer body").unwrap();

    assert!(!cache
        .renew_validation_receipt_if_generation(&expected, Some(&generation))
        .unwrap()
        .renewed());
    assert!(!cache.validation_receipt_path(expected.number).exists());
}

/// Issue #4436 AC-4: a renewal names which of the four refusals happened, and
/// only a concurrent writer answers `cache_changed`.
///
/// Every refusal used to be reported to operators as "the cache changed; retry
/// the operation". Three of them describe the persisted entry, so retrying
/// re-ran the same refusal against a `meta.json` that never moved.
#[test]
fn validation_renewal_distinguishes_a_concurrent_writer_from_a_stable_cache() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let snapshot = mk_snapshot(42, mk_body_with_spec_and_tasks_in_body("spec", "tasks"));
    cache.write_snapshot(&snapshot).unwrap();
    let generation = cache.current_generation(snapshot.number).unwrap().unwrap();

    assert_eq!(
        cache
            .renew_validation_receipt_if_generation(&snapshot, Some(&generation))
            .unwrap(),
        ValidationReceiptRenewal::Renewed
    );

    // The caller's generation is no longer the persisted one: a real race, and
    // the only outcome a retry can resolve.
    cache.write_snapshot(&snapshot).unwrap();
    let changed = cache
        .renew_validation_receipt_if_generation(&snapshot, Some(&generation))
        .unwrap();
    assert_eq!(changed, ValidationReceiptRenewal::GenerationChanged);
    assert!(changed.cache_changed());

    // The generation is still the caller's, but the persisted bytes are not the
    // validated snapshot. Nothing changed under the caller; the entry is simply
    // not what was validated.
    let current = cache.current_generation(snapshot.number).unwrap().unwrap();
    fs::write(tmp.path().join("42/body.md"), "partial writer body").unwrap();
    let mismatch = cache
        .renew_validation_receipt_if_generation(&snapshot, Some(&current))
        .unwrap();
    assert_eq!(mismatch, ValidationReceiptRenewal::SnapshotMismatch);
    assert!(
        !mismatch.cache_changed(),
        "a stable generation must never be reported as a concurrent writer"
    );

    // No entry at all, and no generation to bind a receipt to.
    let missing = mk_snapshot(43, mk_body_with_spec_and_tasks_in_body("spec", "tasks"));
    let unbound = cache.renew_validation_receipt_if_current(&missing).unwrap();
    assert_eq!(unbound, ValidationReceiptRenewal::EntryUnreadable);
    assert!(!unbound.cache_changed());
}

#[test]
fn malformed_legacy_meta_can_be_replaced_by_an_unconditional_fetch() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let snapshot = mk_snapshot(42, mk_body_with_spec_and_tasks_in_body("repaired", "tasks"));
    fs::create_dir_all(tmp.path().join("42")).unwrap();
    fs::write(tmp.path().join("42/meta.json"), "{malformed").unwrap();
    fs::write(tmp.path().join("42/body.md"), "stale partial body").unwrap();

    match cache
        .load_validated_entry(snapshot.number, Duration::from_secs(60))
        .unwrap()
    {
        ValidatedCacheEntry::Missing { generation: None } => {}
        other => panic!("malformed metadata must route to self-repair, got {other:?}"),
    }
    let committed = cache
        .write_snapshot_if_generation(&snapshot, None)
        .unwrap()
        .expect("unconditional fetch should replace malformed legacy cache");
    assert_eq!(
        cache.load_entry(snapshot.number).unwrap().snapshot,
        snapshot
    );
    assert_eq!(
        cache.current_generation(snapshot.number).unwrap(),
        Some(committed)
    );
}

// RED-57: write_snapshot with body containing comments also writes comments/*.md
#[test]
fn red_57_write_snapshot_with_comments() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let body = "<!-- gwt-spec id=5 version=1 -->\n\
<!-- sections:\n\
plan=comment:100\n\
spec=body\n\
tasks=body\n\
-->\n\
\n\
<!-- artifact:spec BEGIN -->\n\
s\n\
<!-- artifact:spec END -->\n\
\n\
<!-- artifact:tasks BEGIN -->\n\
t\n\
<!-- artifact:tasks END -->\n"
        .to_string();
    let mut snapshot = mk_snapshot(5, body);
    snapshot.comments.push(CommentSnapshot {
        id: CommentId(100),
        body: "<!-- artifact:plan BEGIN -->\nplan body\n<!-- artifact:plan END -->".to_string(),
        updated_at: UpdatedAt::new("t2"),
        origin: None,
    });

    cache.write_snapshot(&snapshot).unwrap();

    let comment_path = tmp.path().join("5/comments/100.md");
    assert!(comment_path.is_file(), "comment file should exist");
    let plan_section = fs::read_to_string(tmp.path().join("5/sections/plan.md")).unwrap();
    assert_eq!(plan_section, "plan body");
}

// RED-58: load_entry reconstructs a SpecBody view consistent with the snapshot
#[test]
fn red_58_load_entry_reconstructs_spec_body() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let body = mk_body_with_spec_and_tasks_in_body("s", "t");
    cache.write_snapshot(&mk_snapshot(11, body)).unwrap();

    let entry: CacheEntry = cache.load_entry(IssueNumber(11)).unwrap();
    let spec_body: SpecBody = entry.spec_body;
    assert_eq!(
        spec_body.meta,
        SpecMeta {
            id: "42".to_string(),
            version: 1
        }
    );
    let expected_index: BTreeMap<SectionName, SectionLocation> = [
        (n("spec"), SectionLocation::Body),
        (n("tasks"), SectionLocation::Body),
    ]
    .into_iter()
    .collect();
    assert_eq!(spec_body.sections_index, SectionsIndex(expected_index));
    assert_eq!(
        spec_body.sections.get(&n("spec")).cloned(),
        Some("s".to_string())
    );
    assert_eq!(
        spec_body.sections.get(&n("tasks")).cloned(),
        Some("t".to_string())
    );
}

// RED-59: read_section for a section that does not exist returns Ok(None)
#[test]
fn red_59_read_missing_section_returns_none() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let body = mk_body_with_spec_and_tasks_in_body("s", "t");
    cache.write_snapshot(&mk_snapshot(1, body)).unwrap();
    let got = cache.read_section(IssueNumber(1), &n("plan")).unwrap();
    assert!(got.is_none());
}

// Regression (CodeRabbit / PR #1943): write_snapshot must sweep
// section files that belonged to a prior snapshot but are absent from
// the current one. Without this, `read_section` returns stale content
// for a section the Issue has already deleted.
#[test]
fn write_snapshot_prunes_stale_section_files() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());

    // v1: spec + tasks sections in the body.
    let body_v1 = mk_body_with_spec_and_tasks_in_body("s1", "t1");
    cache.write_snapshot(&mk_snapshot(42, body_v1)).unwrap();

    let sections_dir = tmp.path().join("42").join("sections");
    assert!(
        sections_dir.join("spec.md").exists(),
        "v1 should have spec.md"
    );
    assert!(
        sections_dir.join("tasks.md").exists(),
        "v1 should have tasks.md"
    );

    // v2: only the `spec` section remains (tasks was removed).
    let body_v2 = "<!-- gwt-spec id=42 version=1 -->\n\
<!-- sections:\n\
spec=body\n\
-->\n\
\n\
<!-- artifact:spec BEGIN -->\n\
s2\n\
<!-- artifact:spec END -->\n"
        .to_string();
    cache.write_snapshot(&mk_snapshot(42, body_v2)).unwrap();

    assert!(
        sections_dir.join("spec.md").exists(),
        "v2 spec.md should still exist"
    );
    assert!(
        !sections_dir.join("tasks.md").exists(),
        "v2 should have pruned the stale tasks.md, but it is still present"
    );

    // Reading the pruned section must return None, not the stale v1
    // content.
    assert!(cache
        .read_section(IssueNumber(42), &n("tasks"))
        .unwrap()
        .is_none());
}

// Companion regression: stale comment files must also be swept when a
// snapshot drops a comment id.
#[test]
fn write_snapshot_prunes_stale_comment_files() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());

    let mk = |comment_ids: &[u64]| IssueSnapshot {
        author_login: None,
        number: IssueNumber(7),
        title: "Spec 7".into(),
        body: mk_body_with_spec_and_tasks_in_body("s", "t"),
        labels: vec!["design".into()],
        state: IssueState::Open,
        updated_at: UpdatedAt::new("t1"),
        comments: comment_ids
            .iter()
            .map(|id| CommentSnapshot {
                id: CommentId(*id),
                body: format!("comment {id}"),
                updated_at: UpdatedAt::new("t1"),
                origin: None,
            })
            .collect(),
    };

    cache.write_snapshot(&mk(&[100, 200, 300])).unwrap();
    let comments_dir = tmp.path().join("7").join("comments");
    assert!(comments_dir.join("100.md").exists());
    assert!(comments_dir.join("200.md").exists());
    assert!(comments_dir.join("300.md").exists());

    cache.write_snapshot(&mk(&[100, 300])).unwrap();
    assert!(comments_dir.join("100.md").exists());
    assert!(
        !comments_dir.join("200.md").exists(),
        "v2 must prune the dropped 200.md"
    );
    assert!(comments_dir.join("300.md").exists());
}

// SPEC-2017 T-008: apply_labels rewrites the labels array on the cached
// meta.json atomically and leaves the rest of the entry intact. The next
// load_entry must reflect the new labels without a remote refresh.
#[test]
fn apply_labels_overwrites_labels_and_persists_to_meta() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let body = mk_body_with_spec_and_tasks_in_body("spec", "tasks");
    cache.write_snapshot(&mk_snapshot(7, body)).unwrap();

    cache
        .apply_labels(
            IssueNumber(7),
            vec!["design".to_string(), "category-implementation".to_string()],
        )
        .unwrap();

    let reloaded = cache.load_entry(IssueNumber(7)).unwrap();
    assert_eq!(
        reloaded.snapshot.labels,
        vec!["design".to_string(), "category-implementation".to_string()],
    );
    // meta.json is the persisted source of truth; verify the file itself.
    let meta_bytes = fs::read(tmp.path().join("7/meta.json")).unwrap();
    let meta_json: serde_json::Value = serde_json::from_slice(&meta_bytes).unwrap();
    let labels = meta_json
        .get("labels")
        .and_then(|v| v.as_array())
        .expect("meta.json should preserve the labels array");
    let label_strings: Vec<&str> = labels.iter().filter_map(|v| v.as_str()).collect();
    assert_eq!(label_strings, vec!["design", "category-implementation"]);
}

#[test]
fn apply_labels_invalidates_existing_validation_sidecar() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let body = mk_body_with_spec_and_tasks_in_body("spec", "tasks");
    cache.write_snapshot(&mk_snapshot(7, body)).unwrap();
    let receipt = tmp.path().join("7/issue-validation.json");
    fs::write(
        &receipt,
        r#"{"version":1,"generation":"old","validated_at":"now"}"#,
    )
    .unwrap();

    cache
        .apply_labels(IssueNumber(7), vec!["category-done".to_string()])
        .unwrap();

    assert!(
        !receipt.exists(),
        "label-only cache writes must invalidate full-validation proof"
    );
}

#[test]
fn apply_labels_returns_error_when_entry_is_missing() {
    // No prior write_snapshot for #404 — apply_labels must surface
    // a typed error so the caller can map it to a user-friendly message
    // instead of silently succeeding.
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let result = cache.apply_labels(IssueNumber(404), vec!["category-draft".to_string()]);
    assert!(
        result.is_err(),
        "apply_labels on a missing entry must error",
    );
}

#[test]
fn apply_labels_does_not_disturb_body_or_sections() {
    // The cache also stores body.md and sections/*.md. A phase change
    // must not touch those — otherwise local edits in flight could be
    // clobbered by a phase write-back.
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let body = mk_body_with_spec_and_tasks_in_body("immutable spec", "immutable tasks");
    cache
        .write_snapshot(&mk_snapshot(11, body.clone()))
        .unwrap();

    cache
        .apply_labels(IssueNumber(11), vec!["category-done".to_string()])
        .unwrap();

    let body_on_disk = fs::read_to_string(tmp.path().join("11/body.md")).unwrap();
    assert_eq!(body_on_disk, body, "body.md must remain byte-identical");
    let spec_section = fs::read_to_string(tmp.path().join("11/sections/spec.md")).unwrap();
    assert_eq!(spec_section, "immutable spec");
}

// Regression: When an Issue body contains gwt-spec marker patterns as prose
// or code (e.g., a plain bug Issue describing the SPEC format), the loose
// substring detection in `gwt::issue_cache::is_spec_issue` triggers
// `gh issue view` and ends up calling `write_snapshot` with a body whose
// header parses but whose sections index is malformed. Previously this
// surfaced as `body parse error: broken index map: ...` and propagated up
// to the GUI Issue refresh.
//
// The cache layer now splits responsibilities to absorb the regression
// without introducing a data-loss vector on real SPECs that happen to be
// transiently malformed:
//
// - `write_snapshot` is lenient: it always caches `body.md` and `meta.json`
//   verbatim. Sections are only materialized when parse succeeds.
// - `load_entry` is strict for header-present-but-malformed bodies. It
//   returns `None` so `SpecOps::write_section` never operates on an empty
//   sections map (which would otherwise rewrite the body's section index
//   with only the freshly-edited section, orphaning any content stored in
//   the comments referenced by the malformed index).
// - `load_entry` still surfaces plain Issues (no header) with an empty
//   `SpecBody` so the GUI list keeps showing them.
#[test]
fn write_snapshot_falls_back_to_plain_when_sections_index_is_malformed() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());

    // Body has a structurally valid gwt-spec header but the sections
    // index is on a single line (as it would be when quoted in prose),
    // which `parse_index_map` cannot disentangle.
    let body = "Background:\n\
<!-- gwt-spec id=42 version=1 -->\n\
<!-- sections: plan=comment:777 spec=body tasks=body -->\n\
\n\
Rest of the body is human prose, not a real SPEC.\n"
        .to_string();
    let snapshot = IssueSnapshot {
        author_login: None,
        number: IssueNumber(123),
        title: "Plain Issue with SPEC-looking prose".into(),
        body: body.clone(),
        labels: vec!["bug".into()],
        state: IssueState::Open,
        updated_at: UpdatedAt::new("t1"),
        comments: Vec::new(),
    };

    cache
        .write_snapshot(&snapshot)
        .expect("write_snapshot must succeed even when SPEC parse fails");

    // Body and meta should be present and verbatim.
    let body_on_disk = fs::read_to_string(tmp.path().join("123/body.md")).unwrap();
    assert_eq!(body_on_disk, body);
    assert!(tmp.path().join("123/meta.json").is_file());

    // Sections directory must exist but be empty.
    let sections_dir = tmp.path().join("123/sections");
    assert!(sections_dir.is_dir());
    let leftover: Vec<_> = fs::read_dir(&sections_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .collect();
    assert!(
        leftover.is_empty(),
        "sections/ must be empty for fallback-cached entry (got: {:?})",
        leftover.iter().map(|e| e.file_name()).collect::<Vec<_>>()
    );

    // Issue #4392: load_entry surfaces the entry with an empty SpecBody and
    // the parse error, instead of hiding it. Hiding it made every validated
    // read (issue.view / edit / comment) fail forever, because the receipt
    // renewal could never reload what it had just written.
    // `SpecOps::write_section` refuses entries carrying the marker, so the
    // orphaned-comment hazard stays closed.
    let entry = cache
        .load_entry(IssueNumber(123))
        .expect("load_entry must surface header-present-but-malformed entries");
    assert_eq!(entry.snapshot.body, body);
    assert!(entry.spec_body.sections.is_empty());
    assert!(
        entry
            .spec_parse_error
            .as_deref()
            .is_some_and(|error| error.contains("broken index map")),
        "{:?}",
        entry.spec_parse_error
    );

    assert!(
        cache
            .renew_validation_receipt_if_current(&snapshot)
            .unwrap()
            .renewed(),
        "a malformed SPEC body must still receive a validation receipt"
    );
    assert!(matches!(
        cache
            .load_validated_entry(IssueNumber(123), Duration::from_secs(60))
            .unwrap(),
        ValidatedCacheEntry::Fresh(_)
    ));
}

// Companion to the previous test: a plain Issue (no `<!-- gwt-spec id=...`
// header at all) must still surface from `load_entry` with an empty
// `SpecBody`, so the GUI keeps listing it. Hiding plain Issues by accident
// would silently drop bug reports / docs / chores from the Issue window.
#[test]
fn load_entry_surfaces_plain_issue_with_empty_spec_body() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());

    let body = "Just a plain bug report.\nNo gwt-spec markers here.\n".to_string();
    let snapshot = IssueSnapshot {
        author_login: None,
        number: IssueNumber(456),
        title: "Plain bug".into(),
        body: body.clone(),
        labels: vec!["bug".into()],
        state: IssueState::Open,
        updated_at: UpdatedAt::new("t1"),
        comments: Vec::new(),
    };
    cache.write_snapshot(&snapshot).unwrap();

    let entry = cache
        .load_entry(IssueNumber(456))
        .expect("plain Issue must surface from load_entry");
    assert_eq!(entry.snapshot.number, IssueNumber(456));
    assert_eq!(entry.snapshot.body, body);
    assert!(entry.spec_body.sections.is_empty());
}

// Issue #4392 AC-3: the recovery primitive writes the snapshot and publishes
// its receipt under one lock, so no caller can be left holding a cached entry
// that carries no proof.
#[test]
fn write_snapshot_with_receipt_publishes_proof_in_one_step() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let snapshot = mk_snapshot(42, mk_body_with_spec_and_tasks_in_body("spec", "tasks"));

    assert_eq!(
        cache.write_snapshot_with_receipt(&snapshot).unwrap(),
        ValidationReceiptRenewal::Renewed
    );
    assert!(cache.validation_receipt_path(snapshot.number).exists());
    match cache
        .load_validated_entry(snapshot.number, Duration::from_secs(60))
        .unwrap()
    {
        ValidatedCacheEntry::Fresh(entry) => assert_eq!(entry.entry.snapshot, snapshot),
        other => panic!("expected fresh validated entry, got {other:?}"),
    }
}

// Issue #4392 AC-3 / AC-5: an entry whose receipt was deleted (every
// `write_snapshot` leaves that state) is repaired without a second round trip.
#[test]
fn write_snapshot_with_receipt_repairs_an_entry_that_lost_its_receipt() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let snapshot = mk_snapshot(42, mk_body_with_spec_and_tasks_in_body("spec", "tasks"));
    cache.write_snapshot(&snapshot).unwrap();
    assert!(
        !cache.validation_receipt_path(snapshot.number).exists(),
        "write_snapshot is the state this repair has to recover from"
    );

    assert_eq!(
        cache.write_snapshot_with_receipt(&snapshot).unwrap(),
        ValidationReceiptRenewal::Renewed
    );
    assert!(matches!(
        cache
            .load_validated_entry(snapshot.number, Duration::from_secs(60))
            .unwrap(),
        ValidatedCacheEntry::Fresh(_)
    ));
}

// Issue #4392 AC-4: `reason()` says what went wrong; a caller also has to be
// able to say what to do. Every outcome a retry cannot clear must name the
// repair operation instead of repeating that a retry will not help.
#[test]
fn every_renewal_outcome_names_the_operation_that_recovers_it() {
    assert!(ValidationReceiptRenewal::Renewed.remedy().is_empty());
    assert_eq!(
        ValidationReceiptRenewal::GenerationChanged.remedy(),
        "retry the operation"
    );

    for outcome in [
        ValidationReceiptRenewal::GenerationMissing,
        ValidationReceiptRenewal::EntryUnreadable,
        ValidationReceiptRenewal::SnapshotMismatch,
    ] {
        assert!(
            !outcome.cache_changed(),
            "{outcome:?} is not a concurrent writer"
        );
        assert!(
            outcome.remedy().contains("issue.cache.repair"),
            "{outcome:?} never clears on a retry, so it must name the repair operation, got {:?}",
            outcome.remedy()
        );
    }
}

// ---------------------------------------------------------------------------
// Issue #7643: the close intake record behind "completed today"
// ---------------------------------------------------------------------------

fn snapshot_in_state(number: u64, state: IssueState) -> IssueSnapshot {
    IssueSnapshot {
        state,
        ..mk_snapshot(number, "plain body".to_string())
    }
}

#[test]
fn taking_in_a_close_of_a_cached_open_issue_records_it_once() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    cache
        .write_snapshot(&snapshot_in_state(10, IssueState::Open))
        .unwrap();
    assert!(cache.close_intake_records().is_empty());

    cache
        .write_snapshot(&snapshot_in_state(10, IssueState::Closed))
        .unwrap();
    // Writing the already closed Issue again is not another close.
    cache
        .write_snapshot(&snapshot_in_state(10, IssueState::Closed))
        .unwrap();

    let records = cache.close_intake_records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].number, 10);
    assert!(
        gwt_core::timestamp::UtcTimestamp::parse_rfc3339(&records[0].ingested_at).is_some(),
        "the record carries when gwt took the close in: {}",
        records[0].ingested_at
    );
}

#[test]
fn an_issue_first_seen_closed_is_not_a_close_taken_in() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    cache
        .write_snapshot(&snapshot_in_state(11, IssueState::Closed))
        .unwrap();
    assert!(cache.close_intake_records().is_empty());
}

#[test]
fn close_intake_keeps_only_recent_records() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    fs::create_dir_all(tmp.path()).unwrap();
    fs::write(
        tmp.path().join("close-intake.jsonl"),
        "{\"number\":1,\"ingested_at\":\"2020-01-01T00:00:00Z\"}\nnot json\n",
    )
    .unwrap();
    cache
        .write_snapshot(&snapshot_in_state(12, IssueState::Open))
        .unwrap();
    cache
        .write_snapshot(&snapshot_in_state(12, IssueState::Closed))
        .unwrap();

    let numbers: Vec<u64> = cache
        .close_intake_records()
        .iter()
        .map(|record| record.number)
        .collect();
    assert_eq!(numbers, vec![12], "old and unreadable lines are dropped");
    let persisted = fs::read_to_string(tmp.path().join("close-intake.jsonl")).unwrap();
    assert_eq!(persisted.lines().count(), 1);
}

#[test]
fn removing_an_issue_drops_it_from_every_read() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    cache
        .write_snapshot(&snapshot_in_state(13, IssueState::Open))
        .unwrap();
    cache
        .write_snapshot(&snapshot_in_state(14, IssueState::Open))
        .unwrap();
    assert_eq!(cache.list_summaries().unwrap().len(), 2);

    let before = cache.revision().unwrap();
    cache.remove_issue(IssueNumber(13)).unwrap();
    let removed = cache.revision().unwrap();
    assert_ne!(removed, before, "list readers must notice the removal");
    // Removing what is already gone is not an error.
    cache.remove_issue(IssueNumber(13)).unwrap();
    assert_eq!(cache.revision().unwrap(), removed);

    assert!(cache.load_entry(IssueNumber(13)).is_none());
    let numbers: Vec<u64> = cache
        .list_summaries()
        .unwrap()
        .iter()
        .map(|summary| summary.number)
        .collect();
    assert_eq!(numbers, vec![14]);
}

/// SPEC semantic-search-infrastructure FR-448: a closed Issue leaves a note.
#[test]
fn a_released_closed_issue_leaves_only_its_note() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let number = IssueNumber(14);
    let mut open = snapshot_in_state(14, IssueState::Open);
    open.comments = vec![CommentSnapshot {
        id: CommentId(5),
        body: "a long talk".into(),
        updated_at: open.updated_at.clone(),
        origin: None,
    }];
    cache.write_snapshot(&open).unwrap();

    let note = IssueSnapshot {
        body: "Blocked-by: #3".into(),
        ..snapshot_in_state(14, IssueState::Closed)
    };
    let generation = cache.current_generation(number).unwrap();
    assert!(cache
        .release_closed_if_generation(&note, None)
        .unwrap()
        .is_none());
    assert!(cache.load_entry(number).is_some(), "another writer won");
    let revision = cache.revision().unwrap();
    assert!(cache
        .release_closed_if_generation(&note, generation.as_ref())
        .unwrap()
        .is_some());

    assert!(cache.load_entry(number).is_none());
    assert!(cache.list_entries().unwrap().is_empty());
    let meta = cache.load_meta(number).unwrap();
    assert_eq!((meta.state.as_str(), meta.released), ("closed", true));
    let summary = cache.load_summary(number).unwrap();
    assert!(summary.released);
    assert_eq!(summary.body, "Blocked-by: #3");
    assert_eq!(*cache.list_summaries().unwrap()[0], summary);
    let mut files = fs::read_dir(tmp.path().join("14"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect::<Vec<_>>();
    files.sort();
    assert_eq!(files, ["body.md", "meta.json"]);
    assert_eq!(cache.close_intake_records().len(), 1);
    assert_ne!(cache.revision().unwrap(), revision);

    // Reading the Issue from GitHub again brings all of it back.
    cache.write_snapshot(&open).unwrap();
    let back = cache.load_entry(number).unwrap().snapshot;
    assert_eq!((back.body, back.comments.len()), (open.body, 1));
    assert!(!cache.load_summary(number).unwrap().released);
}

#[test]
fn a_note_of_an_issue_first_seen_closed_reaches_list_readers() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let before = cache.revision().unwrap();
    cache
        .release_closed_if_generation(&snapshot_in_state(15, IssueState::Closed), None)
        .unwrap()
        .unwrap();
    assert_ne!(cache.revision().unwrap(), before);
    assert!(cache.close_intake_records().is_empty());
}

#[test]
fn an_open_issue_is_never_released() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let open = snapshot_in_state(16, IssueState::Open);
    cache.write_snapshot(&open).unwrap();
    let generation = cache.current_generation(open.number).unwrap();
    assert!(cache
        .release_closed_if_generation(&open, generation.as_ref())
        .is_err());
    assert!(cache.load_entry(open.number).is_some());
}
