//! Contract tests for the `spec_ops` module (SPEC-12 tdd.md Layer 7).

use gwt_github::{
    client::{
        fake::FakeIssueClient, ApiError, CommentId, CommentSnapshot, FetchResult, IssueClient,
        IssueNumber, IssueSnapshot, IssueState, UpdatedAt,
    },
    sections::SectionName,
    spec_ops::{SpecOps, SpecOpsError},
    Cache,
};
use tempfile::TempDir;

fn n(s: &str) -> SectionName {
    SectionName(s.to_string())
}

#[test]
fn legacy_artifact_plan_reads_and_edits_through_canonical_sections() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    let number = IssueNumber(1);
    let mut snapshot = seed_spec(&client, &cache, 1, "spec", "tasks");
    snapshot.body =
        "<!-- GWT_SPEC_ID:#1 -->\n\n## Artifact Index\n\n- `doc:spec.md`\n- `doc:plan.md`".into();
    for (id, name, content) in [
        (7, "plan", "older"),
        (9, "spec", "spec"),
        (8, "plan", "latest"),
    ] {
        snapshot.comments.push(CommentSnapshot {
            id: CommentId(id),
            body: format!(
                "<!-- GWT_SPEC_ARTIFACT:doc:{name}.md -->\r\ndoc:{name}.md\r\n\r\n{content}"
            ),
            updated_at: UpdatedAt::new("legacy"),
            origin: None,
        });
    }
    cache.write_snapshot(&snapshot).unwrap();
    // A pre-upgrade cache holds the raw comments without materialized sections.
    let cached_plan = tmp.path().join("1/sections/plan.md");
    if cached_plan.exists() {
        std::fs::remove_file(cached_plan).unwrap();
    }
    client.seed(snapshot.clone());
    let ops = SpecOps::new(client, cache);
    assert_eq!(ops.read_section(number, &n("plan")).unwrap(), "latest");
    let receipt = ops.write_section(number, &n("plan"), "updated").unwrap();
    assert_eq!(receipt.verification_error, None);
    assert_eq!(ops.read_section(number, &n("plan")).unwrap(), "updated");
    assert_eq!(ops.read_section(number, &n("spec")).unwrap(), "spec");
    let gwt_github::client::FetchResult::Updated(after) = ops.client().fetch(number, None).unwrap()
    else {
        panic!("expected unconditional snapshot");
    };
    assert!(after.body.contains("## Artifact Index"));
    assert!(after.body.contains("spec=comment:9"));
    assert!(snapshot
        .comments
        .iter()
        .all(|comment| after.comments.contains(comment)));
}

/// A change made from the section keeps what another writer put there between
/// the first read and the write.
#[test]
fn a_rewrite_starts_from_what_the_section_holds_under_the_lock() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    seed_spec(&client, &cache, 1, "original", "tasks");
    let ops = SpecOps::new(client, cache);
    let number = IssueNumber(1);
    assert_eq!(ops.read_section(number, &n("spec")).unwrap(), "original");
    ops.write_section(number, &n("spec"), "original\nanother writer")
        .unwrap();
    ops.rewrite_section(number, &n("spec"), |current, _| {
        Ok(format!("{}\nmine", current.unwrap()))
    })
    .unwrap();
    assert_eq!(
        ops.read_section(number, &n("spec")).unwrap(),
        "original\nanother writer\nmine"
    );
    let refused = ops.rewrite_section(number, &n("spec"), |_, _| {
        Err(SpecOpsError::Validation("no".into()))
    });
    assert!(refused.is_err());
    assert_eq!(
        ops.read_section(number, &n("spec")).unwrap(),
        "original\nanother writer\nmine"
    );
}

#[test]
fn section_markers_are_rejected_before_any_write() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    seed_spec(&client, &cache, 1, "original", "tasks");
    let ops = SpecOps::new(client, cache);
    ops.write_section(IssueNumber(1), &n("plan"), "original plan")
        .unwrap();
    for (section, content) in [
        ("spec", "<!-- artifact:spec END -->"),
        (
            "plan",
            "<!-- artifact:plan BEGIN -->\nreplacement\n<!-- artifact:plan END -->",
        ),
    ] {
        let before = ops.client().fetch(IssueNumber(1), None).unwrap();
        let calls = ops.client().call_log().len();
        let error = ops
            .write_section(IssueNumber(1), &n(section), content)
            .unwrap_err();
        assert!(matches!(error, SpecOpsError::Validation(_)), "{error}");
        assert!(
            error
                .to_string()
                .contains("markers are added by the operation"),
            "{error}"
        );
        assert!(!ops.client().call_log()[calls..].iter().any(|call| {
            call.starts_with("patch_") || call.starts_with("create_") || call.starts_with("delete_")
        }));
        assert_eq!(ops.client().fetch(IssueNumber(1), None).unwrap(), before);
        assert!(ops.diagnose(IssueNumber(1)).unwrap().is_empty());
    }
}

#[test]
fn repair_broken_spec_and_tasks_restores_diagnosis_and_editing() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    let mut snapshot = seed_spec(&client, &cache, 1, "spec", "tasks");
    snapshot.body = "<!-- gwt-spec id=1 version=1 -->\n<!-- sections:\nspec=body\ntasks=comment:7\n-->\n<!-- artifact:spec BEGIN -->\n<!-- artifact:spec BEGIN -->\nspec\n<!-- artifact:spec END -->\n<!-- artifact:spec END -->\n".into();
    snapshot.comments.push(CommentSnapshot {
        id: CommentId(7),
        body: "<!-- artifact:tasks BEGIN -->\n<!-- artifact:tasks BEGIN -->\ntasks\n<!-- artifact:tasks END -->\n<!-- artifact:tasks END -->\n".into(),
        updated_at: UpdatedAt::new("broken"), origin: None,
    });
    client.seed(snapshot);
    let ops = SpecOps::new(client, cache);
    assert!(!ops.diagnose(IssueNumber(1)).unwrap().is_empty());
    assert_eq!(
        ops.repair_sections(IssueNumber(1)).unwrap(),
        vec!["body", "comment:7"]
    );
    assert!(ops.diagnose(IssueNumber(1)).unwrap().is_empty());
    ops.write_section(IssueNumber(1), &n("tasks"), "repaired tasks")
        .unwrap();
    assert_eq!(
        ops.read_section(IssueNumber(1), &n("tasks")).unwrap(),
        "repaired tasks"
    );
}

#[test]
fn archive_explicit_orphan_preserves_payload_and_active_sections() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    let original = seed_spec(&client, &cache, 1, "current spec", "current tasks");
    let orphan = client
        .create_comment(
            IssueNumber(1),
            "<!-- artifact:tasks BEGIN -->\nold tasks\n\nliteral artifact:tasks stays\n<!-- artifact:tasks END -->",
        )
        .unwrap();
    let ops = SpecOps::new(client, cache);
    assert!(!ops.diagnose(IssueNumber(1)).unwrap().is_empty());

    assert_eq!(
        ops.archive_orphan_comments(IssueNumber(1), &[orphan.id.0])
            .unwrap(),
        vec![format!("comment:{}", orphan.id.0)]
    );

    assert_eq!(
        ops.client().comments(IssueNumber(1))[0].body,
        "<!-- archived-artifact:tasks BEGIN -->\nold tasks\n\nliteral artifact:tasks stays\n<!-- archived-artifact:tasks END -->"
    );
    let gwt_github::client::FetchResult::Updated(after) =
        ops.client().fetch(IssueNumber(1), None).unwrap()
    else {
        panic!("expected unconditional snapshot");
    };
    assert_eq!(after.body, original.body);
    assert_eq!(
        ops.read_section(IssueNumber(1), &n("tasks")).unwrap(),
        "current tasks"
    );
    assert!(ops.diagnose(IssueNumber(1)).unwrap().is_empty());
}

#[test]
fn archive_multipart_and_incomplete_orphans_preserves_bytes_and_can_retry() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    let original = seed_spec(&client, &cache, 1, "current spec", "current tasks");
    let bodies = [
        "<!-- artifact:tasks BEGIN part=1/2 -->\r\n\r\n古い本文 artifact:tasks\r\n<!-- artifact:tasks END part=1/2 -->",
        "<!-- artifact:tasks BEGIN part=2/2 -->\nremaining tasks\n\n<!-- artifact:tasks END part=2/2 -->",
        "<!-- artifact:spec BEGIN part=1/9 -->\nincomplete staged spec\n<!-- artifact:spec END part=1/9 -->",
    ];
    let ids: Vec<_> = bodies
        .iter()
        .map(|body| client.create_comment(IssueNumber(1), body).unwrap().id.0)
        .collect();
    let ops = SpecOps::new(client, cache);
    assert!(ops.diagnose(IssueNumber(1)).unwrap().contains("part=1/9"));

    let expected: Vec<_> = ids.iter().map(|id| format!("comment:{id}")).collect();
    // A previous attempt may have retired only the first selected comment.
    ops.archive_orphan_comments(IssueNumber(1), &ids[..1])
        .unwrap();
    assert_eq!(
        ops.archive_orphan_comments(IssueNumber(1), &ids).unwrap(),
        expected
    );
    for (comment, body) in ops.client().comments(IssueNumber(1)).iter().zip(bodies) {
        assert_eq!(
            comment.body,
            body.replace("<!-- artifact:", "<!-- archived-artifact:")
        );
    }
    let gwt_github::client::FetchResult::Updated(after) =
        ops.client().fetch(IssueNumber(1), None).unwrap()
    else {
        panic!("expected unconditional snapshot");
    };
    assert_eq!(after.body, original.body);
    assert_eq!(
        ops.read_section(IssueNumber(1), &n("spec")).unwrap(),
        "current spec"
    );
    assert_eq!(
        ops.read_section(IssueNumber(1), &n("tasks")).unwrap(),
        "current tasks"
    );
    assert!(ops.diagnose(IssueNumber(1)).unwrap().is_empty());

    let calls = ops.client().call_log().len();
    assert_eq!(
        ops.archive_orphan_comments(IssueNumber(1), &ids).unwrap(),
        expected
    );
    assert!(!ops.client().call_log()[calls..]
        .iter()
        .any(|call| call.starts_with("patch_")
            || call.starts_with("create_")
            || call.starts_with("delete_")));
    assert_eq!(
        ops.client().fetch(IssueNumber(1), None).unwrap(),
        gwt_github::client::FetchResult::Updated(after)
    );
}

#[test]
fn archive_refuses_an_orphan_changed_after_preflight() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    seed_spec(&client, &cache, 1, "current spec", "current tasks");
    let orphan = client.create_comment(IssueNumber(1),
        "<!-- artifact:tasks BEGIN part=1/9 -->\nold tasks\n<!-- artifact:tasks END part=1/9 -->").unwrap();
    let writer = client.clone();
    client.after_next_fetch(move || {
        writer
            .patch_comment(orphan.id, "another writer's content")
            .unwrap();
    });
    let ops = SpecOps::new(client, cache);

    assert!(matches!(
        ops.archive_orphan_comments(IssueNumber(1), &[orphan.id.0]),
        Err(SpecOpsError::ConcurrentWrite)
    ));
    assert_eq!(
        ops.client().comments(IssueNumber(1))[0].body,
        "another writer's content"
    );
}

#[test]
fn archive_validates_all_ids_before_touching_an_orphan() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    seed_spec(&client, &cache, 1, "spec", "tasks");
    let ops = SpecOps::new(client, cache);
    let referenced = ops
        .write_section(IssueNumber(1), &n("plan"), "current plan")
        .unwrap();
    let orphan = ops
        .client()
        .create_comment(
            IssueNumber(1),
            "<!-- artifact:tasks BEGIN -->\nold tasks\n<!-- artifact:tasks END -->",
        )
        .unwrap();
    let before = ops.client().fetch(IssueNumber(1), None).unwrap();
    let call_count = ops.client().call_log().len();

    let error = ops
        .archive_orphan_comments(IssueNumber(1), &[orphan.id.0, referenced.comment_ids[0]])
        .unwrap_err();

    assert!(matches!(error, SpecOpsError::Validation(_)), "{error}");
    assert!(error.to_string().contains("referenced"), "{error}");
    assert!(!ops.client().call_log()[call_count..].iter().any(|call| {
        call.starts_with("patch_") || call.starts_with("create_") || call.starts_with("delete_")
    }));
    assert_eq!(ops.client().fetch(IssueNumber(1), None).unwrap(), before);
}

fn mk_body(spec: &str, tasks: &str) -> String {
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

fn seed_spec(
    client: &FakeIssueClient,
    cache: &Cache,
    number: u64,
    spec: &str,
    tasks: &str,
) -> IssueSnapshot {
    let body = mk_body(spec, tasks);
    let snapshot = IssueSnapshot {
        author_login: None,
        number: IssueNumber(number),
        title: format!("SPEC {number}"),
        body,
        labels: vec!["design".to_string(), "category-review".to_string()],
        state: IssueState::Open,
        updated_at: UpdatedAt::new(format!("seed-{number}")),
        comments: Vec::new(),
    };
    client.seed(snapshot.clone());
    cache.write_snapshot(&snapshot).unwrap();
    snapshot
}

// Issue #4392: a body whose gwt-spec header carries an unparseable sections
// index is surfaced by the cache with an empty SpecBody. Writing a section
// from that empty map would rewrite the index and orphan comment-resident
// content, so write_section must refuse before any remote mutation.
#[test]
fn write_section_refuses_body_with_unparseable_sections_index() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    let snapshot = IssueSnapshot {
        author_login: None,
        number: IssueNumber(4388),
        title: "SPEC with a broken index".to_string(),
        body: "<!-- gwt-spec id=4388 version=1 -->\n<!-- sections: {} -->\n\nbody\n".to_string(),
        labels: vec!["design".to_string()],
        state: IssueState::Open,
        updated_at: UpdatedAt::new("seed-4388"),
        comments: Vec::new(),
    };
    client.seed(snapshot.clone());
    cache.write_snapshot(&snapshot).unwrap();

    let ops = SpecOps::new(client, cache);
    let error = ops
        .write_section(IssueNumber(4388), &n("spec"), "new spec")
        .expect_err("a malformed sections index must refuse section writes");

    assert!(matches!(error, SpecOpsError::Validation(_)), "{error:?}");
    assert!(error.to_string().contains("issue.edit"), "{error}");
    let log = ops.client().call_log();
    assert!(
        !log.iter()
            .any(|entry| entry.starts_with("patch_body:") || entry.starts_with("create_comment:")),
        "no remote mutation may happen: {log:?}"
    );
}

// RED-60: read_section with fresh cache -> NotModified -> reads from cache
#[test]
fn red_60_read_section_uses_cache_on_not_modified() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    seed_spec(&client, &cache, 1, "spec content", "tasks content");

    let ops = SpecOps::new(client, cache);
    let got = ops.read_section(IssueNumber(1), &n("tasks")).unwrap();
    assert_eq!(got, "tasks content");

    // Expect exactly one fetch (conditional, returning NotModified) and zero body patches.
    let log = ops.client().call_log();
    assert!(log.contains(&"fetch:#1".to_string()));
    assert!(!log.iter().any(|l| l.starts_with("patch_body:")));
}

// RED-61: read_section after server mutation -> Updated -> cache overwritten
#[test]
fn red_61_read_section_refreshes_cache_when_updated() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    seed_spec(&client, &cache, 1, "v1", "t1");

    // Server-side mutation (simulate someone else editing the issue).
    let new_body = mk_body("v2", "t2");
    client.patch_body(IssueNumber(1), &new_body).unwrap();

    let ops = SpecOps::new(client, cache);
    let got = ops.read_section(IssueNumber(1), &n("spec")).unwrap();
    assert_eq!(got, "v2");

    // Cache must now reflect the new content for the other section too.
    let tasks_got = ops.read_section(IssueNumber(1), &n("tasks")).unwrap();
    assert_eq!(tasks_got, "t2");
}

// RED-62: write_section body->body produces exactly one patch_body call
#[test]
fn red_62_write_section_body_to_body_single_patch() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    seed_spec(&client, &cache, 1, "v1", "t1");

    let ops = SpecOps::new(client, cache);
    ops.write_section(IssueNumber(1), &n("tasks"), "t2")
        .unwrap();

    let log = ops.client().call_log();
    let patch_body_count = log
        .iter()
        .filter(|l| l.starts_with("patch_body:#1"))
        .count();
    assert_eq!(
        patch_body_count, 1,
        "expected exactly one patch_body call, got {patch_body_count}: {log:?}"
    );
    // Cache reflects new content.
    let got = ops.read_section(IssueNumber(1), &n("tasks")).unwrap();
    assert_eq!(got, "t2");
    // Other section preserved byte-for-byte.
    let spec_got = ops.read_section(IssueNumber(1), &n("spec")).unwrap();
    assert_eq!(spec_got, "v1");
}

// RED-63: write_section adding a new section (not in original body) creates a comment
#[test]
fn red_63_write_section_new_section_creates_comment() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    seed_spec(&client, &cache, 1, "v1", "t1");

    let ops = SpecOps::new(client, cache);
    // Add a new plan section — routing defaults plan to comment.
    ops.write_section(IssueNumber(1), &n("plan"), "plan body")
        .unwrap();

    let log = ops.client().call_log();
    let create_comment_count = log
        .iter()
        .filter(|l| l.starts_with("create_comment:#1"))
        .count();
    let patch_body_count = log
        .iter()
        .filter(|l| l.starts_with("patch_body:#1"))
        .count();
    assert_eq!(create_comment_count, 1);
    // Body must be patched at least once (to update index map with the new comment id).
    assert!(patch_body_count >= 1);

    let got = ops.read_section(IssueNumber(1), &n("plan")).unwrap();
    assert_eq!(got, "plan body");
}

// RED-64 (reshaped by SPEC-3248 P7C / #3284): oversized section content is no
// longer a hard failure — the supported multipart writer splits it across
// comments. A write that cannot be performed safely still leaves the cache
// unchanged (see red_92_multipart_failure_zero_partial_overwrite).
#[test]
fn red_64_write_section_oversized_succeeds_via_multipart() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    seed_spec(&client, &cache, 1, "v1", "t1");

    let ops = SpecOps::new(client, cache);
    let huge = oversized_content(70_000);
    ops.write_section(IssueNumber(1), &n("tasks"), &huge)
        .unwrap();

    let got = ops.read_section(IssueNumber(1), &n("tasks")).unwrap();
    assert_eq!(got, huge);
}

// RED-65: create_spec call order: create_issue -> create_comment* -> patch_body
#[test]
fn issue_8632_create_spec_preserves_only_requested_labels_and_call_order() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();

    let ops = SpecOps::new(client, cache);
    let mut sections = std::collections::BTreeMap::new();
    sections.insert(n("spec"), "spec content".to_string());
    sections.insert(n("tasks"), "- [ ] T-001".to_string());
    sections.insert(n("plan"), "plan body".to_string());

    let snap = ops
        .create_spec("Test SPEC", sections, &["documentation".to_string()])
        .unwrap();

    let log = ops.client().call_log();
    let create_issue_idx = log
        .iter()
        .position(|l| l.starts_with("create_issue:"))
        .unwrap();
    let create_comment_idx = log
        .iter()
        .position(|l| l.starts_with("create_comment:"))
        .unwrap();
    let patch_body_idx = log
        .iter()
        .position(|l| l.starts_with("patch_body:"))
        .unwrap();

    assert!(create_issue_idx < create_comment_idx);
    assert!(create_comment_idx < patch_body_idx);

    assert_eq!(snap.labels, ["documentation"]);
}

// RED-66: read_section for missing section returns SectionNotFound
#[test]
fn red_66_read_missing_section_errors() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    seed_spec(&client, &cache, 1, "s", "t");

    let ops = SpecOps::new(client, cache);
    let err = ops.read_section(IssueNumber(1), &n("plan")).unwrap_err();
    assert!(matches!(err, SpecOpsError::SectionNotFound(_)));
}

// ---------------------------------------------------------------------------
// SPEC-3248 P7C bootstrap (#3284): supported multipart section writer
// ---------------------------------------------------------------------------

/// Multi-line content of roughly `target` bytes so the splitter has safe cut
/// points at line boundaries.
fn oversized_content(target: usize) -> String {
    let line = "- [ ] T-xxx multipart writer fixture line with enough text to be realistic\n";
    line.repeat(target / line.len() + 1)
        .trim_end_matches('\n')
        .to_string()
}

// RED-90: oversized write splits into part-marked comments, records every
// comment id in the sections index in part order, and round-trips exactly.
#[test]
fn red_90_multipart_write_creates_part_comments() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    seed_spec(&client, &cache, 1, "v1", "t1");

    let ops = SpecOps::new(client, cache);
    let huge = oversized_content(70_000);
    ops.write_section(IssueNumber(1), &n("tasks"), &huge)
        .unwrap();

    let comments = ops.client().comments(IssueNumber(1));
    let part_comments: Vec<_> = comments
        .iter()
        .filter(|c| c.body.contains("<!-- artifact:tasks BEGIN part="))
        .collect();
    assert!(
        part_comments.len() >= 2,
        "expected >= 2 part comments, got {}",
        part_comments.len()
    );
    for c in &comments {
        assert!(
            c.body.len() <= 65_536,
            "comment body exceeds GitHub limit: {} bytes",
            c.body.len()
        );
    }
    assert!(
        part_comments[0].body.contains("part=1/"),
        "first part comment must carry part=1 marker"
    );

    // Round-trip through a fresh read.
    let got = ops.read_section(IssueNumber(1), &n("tasks")).unwrap();
    assert_eq!(got, huge);
}

// SPEC-3248 P7C T-274: the write receipt carries the operability facts the
// Artifact Operability Record persists — resident location, comment ids in
// part order, and the largest single part payload.
#[test]
fn t274_write_receipt_carries_operability_fields() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    seed_spec(&client, &cache, 1, "v1", "t1");

    let ops = SpecOps::new(client, cache);
    // Body-resident write: no comment ids, one implicit part.
    let receipt = ops
        .write_section(IssueNumber(1), &n("tasks"), "t2")
        .unwrap();
    assert_eq!(receipt.location, "body");
    assert!(receipt.comment_ids.is_empty());
    assert_eq!(receipt.largest_part_bytes, receipt.bytes);

    // Multipart comment-resident write: ids in part order, bounded parts.
    let huge = oversized_content(70_000);
    let receipt = ops
        .write_section(IssueNumber(1), &n("tasks"), &huge)
        .unwrap();
    assert!(
        receipt.parts >= 2,
        "expected multipart, got {}",
        receipt.parts
    );
    assert_eq!(receipt.location, "comments");
    assert_eq!(receipt.comment_ids.len(), receipt.parts);
    assert!(receipt.largest_part_bytes <= 65_536);
    assert!(receipt.largest_part_bytes <= receipt.bytes);
    // The recorded ids must be exactly the part comments, in order.
    let comments = ops.client().comments(IssueNumber(1));
    for (i, id) in receipt.comment_ids.iter().enumerate() {
        let comment = comments.iter().find(|c| c.id.0 == *id).unwrap();
        assert!(
            comment.body.contains(&format!("part={}/", i + 1)),
            "comment {id} must carry part={} marker",
            i + 1
        );
    }
}

// RED-91: shrinking a multipart section back to a small single-comment
// section swaps to one fresh comment and deletes the stale part comments.
#[test]
fn red_91_multipart_shrink_deletes_stale_parts() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    seed_spec(&client, &cache, 1, "v1", "t1");

    let ops = SpecOps::new(client, cache);
    let huge = oversized_content(70_000);
    ops.write_section(IssueNumber(1), &n("tasks"), &huge)
        .unwrap();
    let before = ops.client().comments(IssueNumber(1));
    assert!(before.len() >= 2);

    ops.write_section(IssueNumber(1), &n("tasks"), &oversized_content(20_000))
        .unwrap();

    let log = ops.client().call_log();
    assert!(
        log.iter().any(|l| l.starts_with("delete_comment:")),
        "stale part comments must be deleted: {log:?}"
    );
    let after = ops.client().comments(IssueNumber(1));
    let tasks_comments: Vec<_> = after
        .iter()
        .filter(|c| c.body.contains("<!-- artifact:tasks BEGIN"))
        .collect();
    assert_eq!(
        tasks_comments.len(),
        1,
        "expected exactly one tasks comment after shrink"
    );
    let got = ops.read_section(IssueNumber(1), &n("tasks")).unwrap();
    assert_eq!(got, oversized_content(20_000));
}

// RED-92: a failure while creating part comments must not touch the section
// index — readers keep seeing the previous content (zero partial overwrite).
#[test]
fn red_92_multipart_failure_zero_partial_overwrite() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    seed_spec(&client, &cache, 1, "v1", "t1");

    let ops = SpecOps::new(client, cache);
    // Establish tasks as a comment-resident section first.
    ops.write_section(IssueNumber(1), &n("tasks"), &oversized_content(20_000))
        .unwrap();

    // Now inject a failure on the second part creation of the next write.
    ops.client().fail_create_comment_after(1);
    let huge = oversized_content(70_000);
    let err = ops.write_section(IssueNumber(1), &n("tasks"), &huge);
    assert!(err.is_err(), "expected injected create failure to surface");

    assert_eq!(
        ops.client().comments(IssueNumber(1)).len(),
        1,
        "failed partial creation must clean up unreferenced new comments"
    );

    // The section must still read back as the previous content.
    let got = ops.read_section(IssueNumber(1), &n("tasks")).unwrap();
    assert_eq!(got, oversized_content(20_000));
}

#[test]
fn staged_cleanup_keeps_body_changed_before_partial_create_failure() {
    let (tmp, client, original) = staged_cleanup_fixture();
    let number = original.number;
    client.fail_create_comment_after(2);
    let other_writer = client.clone();
    client.after_next_comment_create(move |created| {
        let FetchResult::Updated(mut changed) = other_writer.fetch(number, None).unwrap() else {
            panic!("expected an unconditional snapshot");
        };
        let comment = changed
            .comments
            .iter_mut()
            .find(|comment| comment.id == created.id)
            .unwrap();
        comment
            .body
            .push_str("\nA concurrent change in the same second.");
        other_writer.seed(changed);
    });
    let ops = SpecOps::new(client, Cache::new(tmp.path().to_path_buf()));

    let error = ops
        .write_section(number, &n("tasks"), &oversized_content(150_000))
        .unwrap_err();
    let expected = ops.client().comments(number);
    assert_eq!(expected.len(), 1, "{:?}", ops.client().call_log());
    assert!(expected[0]
        .body
        .ends_with("A concurrent change in the same second."));
    assert_staged_cleanup_reason(&error, expected[0].id, "changed");
    assert!(
        error
            .to_string()
            .contains("injected create_comment failure"),
        "{error}"
    );
    assert!(ops
        .client()
        .call_log()
        .contains(&"delete_comment:comment:2".to_string()));
    assert_eq!(staged_cleanup_issue(&ops, number).body, original.body);
}

#[test]
fn staged_cleanup_keeps_revision_changed_before_index_swap_conflict() {
    let (tmp, client, original) = staged_cleanup_fixture();
    let number = original.number;
    let other_writer = client.clone();
    let replacement = format!("{}\nA concurrent Issue body change.", original.body);
    let expected_body = replacement.clone();
    client.after_next_comment_create(move |created| {
        other_writer
            .patch_comment(created.id, &created.body)
            .unwrap();
        other_writer.patch_body(number, &replacement).unwrap();
    });
    let ops = SpecOps::new(client, Cache::new(tmp.path().to_path_buf()));

    let error = ops
        .write_section(number, &n("tasks"), &oversized_content(150_000))
        .unwrap_err();
    let remaining = ops.client().comments(number);
    assert_eq!(remaining.len(), 1, "{:?}", ops.client().call_log());
    assert_eq!(remaining[0].id, CommentId(1));
    assert!(!remaining[0].body.contains("A concurrent"));
    assert_staged_cleanup_reason(&error, remaining[0].id, "changed");
    assert!(
        error.to_string().contains("changed during the write"),
        "{error}"
    );
    for deleted in [2, 3] {
        assert!(ops
            .client()
            .call_log()
            .contains(&format!("delete_comment:comment:{deleted}")));
    }
    assert_eq!(staged_cleanup_issue(&ops, number).body, expected_body);
}

#[test]
fn staged_cleanup_preserves_comments_if_cleanup_read_fails() {
    for partial_create in [true, false] {
        let (tmp, client, original) = staged_cleanup_fixture();
        let number = original.number;
        let other_writer = client.clone();
        if partial_create {
            client.fail_create_comment_after(2);
        }
        client.after_next_comment_create(move |_| {
            if partial_create {
                other_writer.fail_next_fetch(ApiError::Network("cleanup read unavailable".into()));
            } else {
                other_writer
                    .patch_body(number, &format!("{}\nA concurrent change.", original.body))
                    .unwrap();
                let reader = other_writer.clone();
                other_writer.after_next_fetch(move || {
                    reader.fail_next_fetch(ApiError::Network("cleanup read unavailable".into()));
                });
            }
        });
        let ops = SpecOps::new(client, Cache::new(tmp.path().to_path_buf()));

        let error = ops
            .write_section(number, &n("tasks"), &oversized_content(150_000))
            .unwrap_err();
        let remaining = ops.client().comments(number);
        assert_eq!(remaining.len(), if partial_create { 2 } else { 3 });
        assert!(!ops
            .client()
            .call_log()
            .iter()
            .any(|call| call.starts_with("delete_comment")));
        for comment in remaining {
            assert_staged_cleanup_reason(&error, comment.id, "cleanup read unavailable");
        }
    }
}

#[test]
fn staged_cleanup_preserves_latest_references_and_removes_unchanged_unreferenced_parts() {
    for partial_create in [true, false] {
        let (tmp, client, original) = staged_cleanup_fixture();
        let number = original.number;
        let other_writer = client.clone();
        if partial_create {
            client.fail_create_comment_after(2);
        }
        client.after_next_comment_create(move |created| {
            let latest = original.body.replacen(
                "tasks=body",
                &format!("tasks=body\nnotes={}", created.id),
                1,
            );
            other_writer.patch_body(number, &latest).unwrap();
        });
        let ops = SpecOps::new(client, Cache::new(tmp.path().to_path_buf()));

        let error = ops
            .write_section(number, &n("tasks"), &oversized_content(150_000))
            .unwrap_err();
        let remaining = ops.client().comments(number);
        assert_eq!(remaining.len(), 1, "{:?}", ops.client().call_log());
        assert_eq!(remaining[0].id, CommentId(1));
        assert!(staged_cleanup_issue(&ops, number)
            .body
            .contains("notes=comment:1"));
        assert_staged_cleanup_reason(&error, remaining[0].id, "referenced");
        assert!(ops
            .client()
            .call_log()
            .contains(&"delete_comment:comment:2".to_string()));
    }
}

#[test]
fn staged_cleanup_keeps_all_parts_when_a_section_index_row_is_duplicated() {
    for reference_first in [true, false] {
        assert_staged_cleanup_rejects_ambiguous_index(
            reference_first,
            |body, first, second| {
                body.replacen(
                    "tasks=body",
                    &format!("tasks=body\nnotes={first}\nnotes={second}"),
                    1,
                )
            },
            "duplicate row",
        );
    }
}

#[test]
fn staged_cleanup_keeps_all_parts_when_index_blocks_are_duplicated() {
    for reference_first in [true, false] {
        assert_staged_cleanup_rejects_ambiguous_index(
            reference_first,
            |body, first, second| {
                body.replacen(
                "<!-- sections:\nspec=body\ntasks=body\n-->",
                &format!("<!-- sections:\nspec=body\ntasks=body\nnotes={first}\n-->\n<!-- sections:\nspec=body\ntasks=body\nnotes={second}\n-->"),
                1,
            )
            },
            "multiple index blocks",
        );
    }
}

fn assert_staged_cleanup_rejects_ambiguous_index(
    reference_first: bool,
    duplicate_index: impl FnOnce(&str, &str, &str) -> String + Send + 'static,
    reason: &str,
) {
    let (tmp, client, original) = staged_cleanup_fixture();
    let number = original.number;
    let other_writer = client.clone();
    client.fail_create_comment_after(2);
    client.after_next_comment_create(move |created| {
        let reference = created.id.to_string();
        let (first, second) = if reference_first {
            (&reference[..], "body")
        } else {
            ("body", &reference[..])
        };
        let latest = duplicate_index(&original.body, first, second);
        assert_ne!(
            latest, original.body,
            "the fixture must introduce an ambiguous index"
        );
        other_writer.patch_body(number, &latest).unwrap();
    });
    let ops = SpecOps::new(client, Cache::new(tmp.path().to_path_buf()));

    let error = ops
        .write_section(number, &n("tasks"), &oversized_content(150_000))
        .unwrap_err();
    let remaining = ops.client().comments(number);
    assert_eq!(remaining.len(), 2, "{:?}", ops.client().call_log());
    assert!(!ops
        .client()
        .call_log()
        .iter()
        .any(|call| call.starts_with("delete_comment")));
    let SpecOpsError::StagedCleanupIncomplete { cause, details } = error else {
        panic!("expected the original failure with cleanup details, got {error}");
    };
    assert!(matches!(cause.as_ref(), SpecOpsError::Api(_)), "{cause}");
    for comment in remaining {
        assert!(details.contains(&comment.id.to_string()), "{details}");
    }
    assert!(details.contains(reason), "{details}");
}

fn staged_cleanup_fixture() -> (TempDir, FakeIssueClient, IssueSnapshot) {
    let tmp = TempDir::new().unwrap();
    let client = FakeIssueClient::new();
    let original = seed_spec(
        &client,
        &Cache::new(tmp.path().to_path_buf()),
        1,
        "v1",
        "t1",
    );
    (tmp, client, original)
}

fn staged_cleanup_issue(ops: &SpecOps<FakeIssueClient>, number: IssueNumber) -> IssueSnapshot {
    let FetchResult::Updated(snapshot) = ops.client().fetch(number, None).unwrap() else {
        panic!("expected an unconditional snapshot");
    };
    snapshot
}

fn assert_staged_cleanup_reason(error: &SpecOpsError, id: CommentId, reason: &str) {
    let message = error.to_string();
    assert!(
        message.contains(&id.to_string()) && message.contains(reason),
        "{message}"
    );
}

// RED-93: post-write readback verifies the remote content actually matches
// what was written; server-side corruption fails closed and rolls back.
#[test]
fn red_93_readback_mismatch_fails_closed() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    seed_spec(&client, &cache, 1, "v1", "t1");

    let ops = SpecOps::new(client, cache);
    ops.write_section(IssueNumber(1), &n("tasks"), &oversized_content(20_000))
        .unwrap();

    ops.client().corrupt_next_create_comment();
    let huge = oversized_content(70_000);
    let err = ops
        .write_section(IssueNumber(1), &n("tasks"), &huge)
        .unwrap_err();
    assert!(
        matches!(err, SpecOpsError::ReadbackMismatch { .. }),
        "expected ReadbackMismatch, got other error"
    );

    // Rollback: the previous content must still be readable.
    let got = ops.read_section(IssueNumber(1), &n("tasks")).unwrap();
    assert_eq!(got, oversized_content(20_000));
}

// RED-94: small single-comment sections keep the in-place patch behavior
// (stable comment id, no create/delete churn).
#[test]
fn red_94_small_section_keeps_in_place_patch() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    seed_spec(&client, &cache, 1, "v1", "t1");

    let ops = SpecOps::new(client, cache);
    ops.write_section(IssueNumber(1), &n("plan"), "plan v1")
        .unwrap();
    let first_id = ops.client().comments(IssueNumber(1))[0].id;

    ops.write_section(IssueNumber(1), &n("plan"), "plan v2")
        .unwrap();

    let log = ops.client().call_log();
    assert!(
        log.iter()
            .any(|l| l.starts_with(&format!("patch_comment:comment:{}", first_id.0))),
        "expected in-place patch of the existing comment: {log:?}"
    );
    assert!(
        !log.iter().any(|l| l.starts_with("delete_comment:")),
        "no delete expected for single->single rewrite: {log:?}"
    );
    let comments = ops.client().comments(IssueNumber(1));
    assert_eq!(comments.len(), 1);
    assert_eq!(comments[0].id, first_id, "comment id must stay stable");
    let got = ops.read_section(IssueNumber(1), &n("plan")).unwrap();
    assert_eq!(got, "plan v2");
}

// RED-95: create_spec with an oversized section materializes it as multipart
// comments and round-trips exactly.
#[test]
fn red_95_create_spec_with_oversized_section() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();

    let ops = SpecOps::new(client, cache);
    let huge = oversized_content(70_000);
    let mut sections = std::collections::BTreeMap::new();
    sections.insert(n("spec"), "spec content".to_string());
    sections.insert(n("plan"), huge.clone());

    let snap = ops.create_spec("Oversized SPEC", sections, &[]).unwrap();

    let comments = ops.client().comments(snap.number);
    for c in &comments {
        assert!(c.body.len() <= 65_536);
    }
    let got = ops.read_section(snap.number, &n("plan")).unwrap();
    assert_eq!(got, huge);
}

// RED-96: #3248-scale roundtrip — ~130 KiB of mixed-width markdown survives
// write -> remote storage -> readback byte-for-byte across >= 3 parts.
#[test]
fn red_96_spec_3248_scale_roundtrip() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    seed_spec(&client, &cache, 1, "v1", "t1");

    let block = "## 2026-07-07 Tasks: 統合ゲート強化\n\n- [ ] **T-100** 検証コマンドと結果を記録する。日本語の説明文を含む現実的なタスク行。\n- [ ] **T-101** stale evidence を拒否し、fail-closed で報告する。\n\n";
    let mut content = String::new();
    while content.len() < 130 * 1024 {
        content.push_str(block);
    }
    let content = content.trim_end_matches('\n').to_string();

    let ops = SpecOps::new(client, cache);
    ops.write_section(IssueNumber(1), &n("tasks"), &content)
        .unwrap();

    let comments = ops.client().comments(IssueNumber(1));
    let parts: Vec<_> = comments
        .iter()
        .filter(|c| c.body.contains("<!-- artifact:tasks BEGIN part="))
        .collect();
    assert!(parts.len() >= 3, "expected >= 3 parts, got {}", parts.len());
    for c in &comments {
        assert!(c.body.len() <= 65_536);
    }
    let got = ops.read_section(IssueNumber(1), &n("tasks")).unwrap();
    assert_eq!(got, content);
}

#[test]
fn missing_index_reference_is_not_reported_as_absent_section() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    let mut snapshot = seed_spec(&client, &cache, 1, "old", "tasks");
    snapshot.body = snapshot.body.replace("spec=body", "spec=comment:999");
    snapshot.updated_at = UpdatedAt::new("missing-reference");
    client.seed(snapshot);
    let ops = SpecOps::new(client, cache);
    let error = ops.read_section(IssueNumber(1), &n("spec")).unwrap_err();
    let message = error.to_string();
    assert!(
        message.contains("index") && message.contains("999"),
        "{message}"
    );
    assert!(!matches!(error, SpecOpsError::SectionNotFound(_)));
}

#[test]
fn spec_edit_review_three_promoting_to_comments_preserves_all_exterior_bytes() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    let number = IssueNumber(1);
    let mut original = seed_spec(&client, &cache, number.0, "old", "tasks");
    let prefix = "Before the managed section  \n\n";
    let suffix = "\n\nAfter the managed section  \r\n\r\n";
    original.body = original.body
        .replace("<!-- artifact:spec BEGIN -->", &format!("{prefix}<!-- artifact:spec BEGIN -->"))
        .replace("<!-- artifact:spec END -->", &format!("<!-- artifact:spec END -->{suffix}"));
    client.seed(original.clone());
    let ops = SpecOps::new(client, cache);

    let content = "A large managed section.\n\n".repeat(1200);
    let receipt = ops.write_section(number, &n("spec"), &content).unwrap();
    assert_eq!(receipt.location, "comments");
    let new_index = format!("spec=comment:{}", receipt.comment_ids[0]);
    let expected = original.body
        .replace("<!-- artifact:spec BEGIN -->\nold\n<!-- artifact:spec END -->", "")
        .replace("spec=body", &new_index);
    let gwt_github::client::FetchResult::Updated(after) = ops.client().fetch(number, None).unwrap()
    else {
        panic!("expected unconditional snapshot");
    };
    assert_eq!(after.body, expected);
}

fn assert_no_section_writes_since(client: &FakeIssueClient, start: usize) {
    let calls = client.call_log();
    assert!(
        !calls[start..].iter().any(|call| call.starts_with("patch_")
            || call.starts_with("create_") || call.starts_with("delete_")),
        "{:?}", &calls[start..]
    );
}

#[test]
fn spec_edit_review_three_refuses_body_conflict_before_creating_any_comments() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    let number = IssueNumber(1);
    let mut changed = seed_spec(&client, &cache, number.0, "old", "tasks");
    changed.body.push_str("\nA concurrent change.\n");
    let writer = client.clone();
    let expected = changed.clone();
    client.after_next_fetch(move || writer.seed(changed));
    let ops = SpecOps::new(client, cache);
    let calls = ops.client().call_log().len();

    let content = "A large managed section.\n\n".repeat(3000);
    let error = ops.write_section(number, &n("spec"), &content).unwrap_err();
    assert!(matches!(error, SpecOpsError::ConcurrentWrite), "{error}");
    assert_no_section_writes_since(ops.client(), calls);
    assert_eq!(ops.client().fetch(number, None).unwrap(),
        gwt_github::client::FetchResult::Updated(expected));
}

#[test]
fn spec_edit_review_three_refuses_comment_conflict_before_patch() {
    assert_existing_comment_conflict_refused(false);
}

#[test]
fn spec_edit_review_three_refuses_comment_conflict_before_multipart_creation() {
    assert_existing_comment_conflict_refused(true);
}

fn assert_existing_comment_conflict_refused(multipart: bool) {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    let number = IssueNumber(1);
    seed_spec(&client, &cache, number.0, "old", "tasks");
    let ops = SpecOps::new(client, cache);
    let name = n("plan");
    let receipt = ops.write_section(number, &name, "original plan").unwrap();
    let gwt_github::client::FetchResult::Updated(mut changed) = ops.client().fetch(number, None).unwrap()
    else {
        panic!("expected unconditional snapshot");
    };
    let comment = changed.comments.iter_mut().find(|comment| comment.id.0 == receipt.comment_ids[0]).unwrap();
    comment.body = comment.body.replace("original plan", "concurrent edit");
    let writer = ops.client().clone();
    let expected = changed.clone();
    ops.client().after_next_fetch(move || writer.seed(changed));
    let calls = ops.client().call_log().len();
    let content = if multipart {
        "A large managed section.\n\n".repeat(3000)
    } else {
        "another plan".into()
    };

    let error = ops.write_section(number, &name, &content).unwrap_err();
    assert!(matches!(error, SpecOpsError::ConcurrentWrite), "{error}");
    assert_no_section_writes_since(ops.client(), calls);
    assert_eq!(ops.client().fetch(number, None).unwrap(),
        gwt_github::client::FetchResult::Updated(expected));
}

#[test]
fn section_write_preserves_same_timestamp_remote_index_update() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    let mut snapshot = seed_spec(&client, &cache, 1, "old", "tasks");
    snapshot.body = mk_body("new remote spec", "tasks");
    // GitHub can retain the same updatedAt for two writes in one second.
    client.seed(snapshot);
    let ops = SpecOps::new(client, cache);
    ops.write_section(IssueNumber(1), &n("tasks"), "new tasks")
        .unwrap();
    assert_eq!(
        ops.read_section(IssueNumber(1), &n("spec")).unwrap(),
        "new remote spec"
    );
}

// Issue #7825: a hand-written SPEC Issue has neither the header nor the
// sections index. Section writes must refuse it with guidance, and
// `wrap_unstructured_body` must turn the unchanged prose into the `spec`
// section so plan / tasks can be saved and read back.
fn seed_headerless(client: &FakeIssueClient, cache: &Cache, number: u64, body: &str) {
    let snapshot = IssueSnapshot {
        author_login: None,
        number: IssueNumber(number),
        title: "hand-written SPEC".to_string(),
        body: body.to_string(),
        labels: vec!["design".to_string()],
        state: IssueState::Open,
        updated_at: UpdatedAt::new(format!("seed-{number}")),
        comments: Vec::new(),
    };
    client.seed(snapshot.clone());
    cache.write_snapshot(&snapshot).unwrap();
}

#[test]
fn headerless_spec_is_wrapped_then_accepts_plan_and_tasks() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    let number = IssueNumber(7691);
    let prose = "## 背景\n\n人が書いた SPEC。\n\n## 受け入れ基準\n\n- [ ] AC-1: something\n";
    seed_headerless(&client, &cache, 7691, &format!("\n{prose}\n"));
    let ops = SpecOps::new(client, cache);

    let error = ops
        .write_section(number, &n("plan"), "plan")
        .expect_err("a headerless SPEC must refuse section writes");
    let message = error.to_string();
    assert!(matches!(error, SpecOpsError::Validation(_)), "{error:?}");
    for needle in [
        "sections index",
        "issue.spec.repair",
        "wrap_body",
        "archive_comments",
    ] {
        assert!(message.contains(needle), "missing {needle}: {message}");
    }
    assert!(
        !ops.client()
            .call_log()
            .iter()
            .any(|entry| entry.starts_with("patch_body:") || entry.starts_with("create_comment:")),
        "refusal must not mutate"
    );

    ops.wrap_unstructured_body(number).unwrap();
    assert_eq!(
        ops.read_section(number, &n("spec")).unwrap(),
        prose.trim_matches('\n')
    );

    ops.write_section(number, &n("plan"), "the plan").unwrap();
    ops.write_section(number, &n("tasks"), "- [ ] T-1: do it")
        .unwrap();
    assert_eq!(ops.read_section(number, &n("plan")).unwrap(), "the plan");
    assert_eq!(
        ops.read_section(number, &n("tasks")).unwrap(),
        "- [ ] T-1: do it"
    );
    assert_eq!(
        ops.read_section(number, &n("spec")).unwrap(),
        prose.trim_matches('\n')
    );
    // The Monitor derives launch readiness from these cached sections.
    let entry = ops.cache().load_entry(number).unwrap();
    assert_eq!(entry.spec_parse_error, None);
    assert!(entry.spec_body.sections.contains_key(&n("plan")));
    assert!(entry.spec_body.sections.contains_key(&n("tasks")));

    let again = ops
        .wrap_unstructured_body(number)
        .expect_err("an already structured SPEC must not be wrapped twice");
    assert!(matches!(again, SpecOpsError::Validation(_)), "{again:?}");
}

#[test]
fn oversized_headerless_spec_is_wrapped_into_comment_parts() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    let number = IssueNumber(7826);
    let prose = "line of a long hand-written SPEC\n".repeat(4000);
    seed_headerless(&client, &cache, 7826, &prose);
    let ops = SpecOps::new(client, cache);

    ops.wrap_unstructured_body(number).unwrap();
    assert_eq!(
        ops.read_section(number, &n("spec")).unwrap(),
        prose.trim_matches('\n')
    );
    ops.write_section(number, &n("plan"), "the plan").unwrap();
    assert_eq!(ops.read_section(number, &n("plan")).unwrap(), "the plan");
}

#[test]
fn wrap_refuses_body_with_artifact_markers() {
    let tmp = TempDir::new().unwrap();
    let cache = Cache::new(tmp.path().to_path_buf());
    let client = FakeIssueClient::new();
    seed_headerless(
        &client,
        &cache,
        9,
        "prose\n<!-- artifact:plan BEGIN -->\nx\n<!-- artifact:plan END -->\n",
    );
    let ops = SpecOps::new(client, cache);
    let error = ops.wrap_unstructured_body(IssueNumber(9)).unwrap_err();
    assert!(matches!(error, SpecOpsError::Validation(_)), "{error:?}");
    assert!(!ops
        .client()
        .call_log()
        .iter()
        .any(|entry| entry.starts_with("patch_body:")));
}
