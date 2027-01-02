//! Contract tests for [`HttpIssueClient`] via the injected [`FakeTransport`]
//! (SPEC-12 tdd.md Layer 5).
//!
//! These tests pin down the exact request shape emitted by the HTTP client:
//! URLs, headers, HTTP methods, and JSON bodies. They also verify that the
//! parsing path handles GraphQL / REST responses correctly and that status
//! code mapping matches [`ApiError`].

use gwt_core::env::ScopedEnvOverride;
use gwt_github::client::{
    http::{
        BinaryHttpResponse, FakeTransport, HttpError, HttpIssueClient, HttpMethod, HttpRequest,
        HttpResponse, HttpTransport, ReqwestTransport,
    },
    ApiError, CommentId, CommitComparisonStatus, CreateRepositoryIssue, FetchResult, IssueClient,
    IssueCloseReason, IssueNumber, IssueState, OwnerMutationError, OwnerRepositoryClient,
    RepositoryActorType, RepositoryAuthorAssociation, RepositoryIdentity, RepositoryIssueKind,
    ResolutionDeadline, SpecListFilter, UpdatedAt,
};
use std::{
    io::ErrorKind,
    net::{TcpListener, TcpStream},
    time::{Duration, Instant, SystemTime},
};

const OWNER_ENV_KEYS: [&str; 4] = [
    "GWT_OWNER_GITHUB_TEST_MODE",
    "GWT_OWNER_GITHUB_REST_BASE",
    "GWT_OWNER_GITHUB_GRAPHQL_URL",
    "GWT_OWNER_GITHUB_TOKEN",
];

fn accept_loopback(listener: &TcpListener) -> TcpStream {
    listener
        .set_nonblocking(true)
        .expect("nonblocking loopback listener");
    // test-hygiene: allow-wall-clock-deadline HANG_GUARD only bounds a client that never connects; the accepted connection decides the verdict.
    let deadline = Instant::now() + gwt_core::deadline_budget::HANG_GUARD;
    loop {
        match listener.accept() {
            Ok((stream, _)) => return stream,
            // test-hygiene: allow-wall-clock-deadline Reads the hang guard declared above.
            Err(error) if error.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                // test-hygiene: allow-short-duration polling interval inside the accept deadline loop; no assertion reads it
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("loopback accept failed: {error}"),
        }
    }
}

fn client_with(transport: FakeTransport) -> HttpIssueClient<FakeTransport> {
    HttpIssueClient::with_transport(transport, "test-token".to_string(), "octo", "gwt")
}

fn ok_body(body: &str) -> HttpResponse {
    HttpResponse {
        status: 200,
        headers: Vec::new(),
        body: body.to_string(),
    }
}

fn graphql_mentions_field(query: &str, field: &str) -> bool {
    query
        .split(|character: char| !character.is_ascii_alphanumeric() && character != '_')
        .any(|token| token == field)
}

fn assert_issue_variables(payload: &serde_json::Value, number: u64) {
    assert_eq!(payload["variables"]["owner"], "octo");
    assert_eq!(payload["variables"]["repo"], "gwt");
    assert_eq!(payload["variables"]["number"], number);
}

#[test]
fn issue_body_update_permission_requires_an_explicit_issue_grant() {
    let transport = FakeTransport::new();
    for (kind, allowed) in [
        ("Issue", serde_json::json!(true)),
        ("Issue", serde_json::json!(false)),
        ("Issue", serde_json::Value::Null),
        ("PullRequest", serde_json::json!(true)),
    ] {
        transport.enqueue(ok_body(
            &serde_json::json!({"data":{"repository":{"issue":{
                "__typename": kind, "viewerCanUpdate": allowed
            }}}}).to_string(),
        ));
    }
    let client = client_with(transport);
    let number = IssueNumber(2001);
    assert!(client.viewer_can_update_issue(number).unwrap());
    assert!(!client.viewer_can_update_issue(number).unwrap());
    assert!(client.viewer_can_update_issue(number).is_err());
    assert!(client.viewer_can_update_issue(number).is_err());

    let recorded = client.transport().recorded();
    assert_eq!(recorded.len(), 4);
    for request in &recorded {
        assert_eq!(request.method, HttpMethod::Post);
        assert_eq!(request.url, "https://api.github.com/graphql");
        let payload: serde_json::Value =
            serde_json::from_str(request.body.as_deref().unwrap()).unwrap();
        assert_issue_variables(&payload, number.0);
        let query = payload["query"].as_str().unwrap();
        assert!(query.trim_start().starts_with("query("));
        assert!(graphql_mentions_field(query, "viewerCanUpdate"));
    }
}

fn created(body: &str) -> HttpResponse {
    HttpResponse {
        status: 201,
        headers: Vec::new(),
        body: body.to_string(),
    }
}

// -----------------------------------------------------------------------
// RED-50: fetch issues a POST to the GraphQL endpoint with Bearer auth
// -----------------------------------------------------------------------
#[test]
fn red_50_fetch_posts_graphql_with_auth() {
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(
        r#"{"data":{"repository":{"issue":{
            "number":2001,"author":{"login":"OriginalCreator"},"title":"T","body":"B","state":"OPEN","updatedAt":"2026-04-08T00:00:00Z",
            "labels":{"nodes":[{"name":"design"},{"name":"category-review"}]},
            "comments":{"nodes":[],"pageInfo":{"hasNextPage":false,"endCursor":null}}
        }}}}"#,
    ));
    let client = client_with(transport);
    let res = client.fetch(IssueNumber(2001), None).unwrap();

    let reqs = client.transport().recorded();
    assert_eq!(reqs.len(), 1);
    let req = &reqs[0];
    assert_eq!(req.method, HttpMethod::Post);
    assert_eq!(req.url, "https://api.github.com/graphql");
    assert!(req
        .headers
        .iter()
        .any(|(k, v)| k == "Authorization" && v == "Bearer test-token"));
    assert!(req
        .headers
        .iter()
        .any(|(k, v)| k == "Content-Type" && v == "application/json"));
    // Body is a JSON payload carrying query + variables.
    let body = req.body.as_deref().unwrap_or("");
    let payload: serde_json::Value = serde_json::from_str(body).unwrap();
    assert!(payload.get("query").is_some());
    assert!(payload["query"]
        .as_str()
        .unwrap()
        .contains("issueOrPullRequest"));
    assert_eq!(payload["variables"]["owner"], "octo");
    assert_eq!(payload["variables"]["repo"], "gwt");
    assert_eq!(payload["variables"]["number"], 2001);

    match res {
        FetchResult::Updated(snap) => {
            assert_eq!(snap.number, IssueNumber(2001));
            assert_eq!(snap.author_login.as_deref(), Some("OriginalCreator"));
            assert_eq!(snap.title, "T");
            assert_eq!(snap.state, IssueState::Open);
            assert_eq!(snap.updated_at, UpdatedAt::new("2026-04-08T00:00:00Z"));
            assert_eq!(snap.labels, vec!["design", "category-review"]);
        }
        _ => panic!("expected Updated"),
    }
}

#[test]
fn fetch_collects_comments_beyond_first_hundred() {
    let transport = FakeTransport::new();
    for (start, end, has_next, cursor) in [(1, 100, true, "page-1"), (101, 101, false, "page-2")] {
        let comments: Vec<_> = (start..=end)
            .map(|id| serde_json::json!({"databaseId":id,"body":format!("comment {id}"),"updatedAt":"T1"}))
            .collect();
        transport.enqueue(ok_body(
            &serde_json::json!({"data":{"repository":{"issue":{
                "number":4613,"title":"Spec","body":"index","state":"OPEN","updatedAt":"T1",
                "comments":{"nodes":comments,"pageInfo":{"hasNextPage":has_next,"endCursor":cursor}}
            }}}})
            .to_string(),
        ));
    }
    let client = client_with(transport);
    let FetchResult::Updated(snapshot) = client.fetch(IssueNumber(4613), None).unwrap() else {
        panic!("expected full snapshot");
    };
    assert_eq!(snapshot.comments.len(), 101);
    assert_eq!(snapshot.comments[100].id, CommentId(101));
    assert_eq!(snapshot.comments[100].body, "comment 101");
    let requests = client.transport().recorded();
    assert_eq!(requests.len(), 2);
    let second: serde_json::Value =
        serde_json::from_str(requests[1].body.as_deref().unwrap()).unwrap();
    assert_eq!(second["variables"]["after"], "page-1");
    assert!(second["query"].as_str().unwrap().contains("after:$after"));
}

#[test]
fn staged_cleanup_rejects_reference_only_on_a_later_page_with_the_same_timestamp() {
    let later_body =
        cleanup_fixture_issue_body().replace("tasks=body", "tasks=body\nnotes=comment:11");
    assert_staged_cleanup_pages(Some(&later_body), "T1", Some("Issue body"));
}

#[test]
fn staged_cleanup_rejects_later_page_with_a_different_issue_timestamp() {
    assert_staged_cleanup_pages(
        Some(cleanup_fixture_issue_body()),
        "T2",
        Some("Issue update time"),
    );
}

#[test]
fn staged_cleanup_requires_the_issue_body_on_every_page() {
    assert_staged_cleanup_pages(None, "T1", Some("Issue body"));
}

#[test]
fn staged_cleanup_compares_all_consistent_comment_pages_before_deleting() {
    assert_staged_cleanup_pages(Some(cleanup_fixture_issue_body()), "T1", None);
}

fn cleanup_fixture_issue_body() -> &'static str {
    "<!-- gwt-spec id=7 version=1 -->\n<!-- sections:\ntasks=body\n-->\n\n<!-- artifact:tasks BEGIN -->\nOriginal tasks\n<!-- artifact:tasks END -->\n"
}

fn staged_cleanup_issue_page(
    body: Option<&str>,
    updated_at: &str,
    comments: serde_json::Value,
    next_cursor: Option<&str>,
) -> HttpResponse {
    ok_body(
        &serde_json::json!({"data":{"repository":{"issue":{
            "__typename": "Issue", "number":7, "title":"SPEC 7", "state":"OPEN",
            "body":body, "updatedAt":updated_at,
            "comments":{"nodes":comments,"pageInfo":{
                "hasNextPage":next_cursor.is_some(), "endCursor":next_cursor
            }}
        }}}})
        .to_string(),
    )
}

fn assert_staged_cleanup_pages(later_body: Option<&str>, later_time: &str, reason: Option<&str>) {
    let transport = FakeTransport::new();
    let original = cleanup_fixture_issue_body();
    for _ in 0..2 {
        transport.enqueue(staged_cleanup_issue_page(
            Some(original),
            "T1",
            serde_json::json!([]),
            None,
        ));
    }
    transport.enqueue(created(
        r#"{"id":11,"body":"staged fragment","updated_at":"C1"}"#,
    ));
    transport.enqueue(HttpResponse {
        status: 422,
        headers: Vec::new(),
        body: r#"{"message":"second part was refused"}"#.into(),
    });
    transport.enqueue(staged_cleanup_issue_page(
        Some(original),
        "T1",
        serde_json::json!([]),
        Some("next"),
    ));
    transport.enqueue(staged_cleanup_issue_page(
        later_body,
        later_time,
        serde_json::json!([{"databaseId":11,"body":"staged fragment","updatedAt":"C1"}]),
        None,
    ));
    if reason.is_none() {
        transport.enqueue(HttpResponse {
            status: 204,
            headers: Vec::new(),
            body: String::new(),
        });
    }
    transport.enqueue(staged_cleanup_issue_page(
        Some(original),
        "T1",
        serde_json::json!([]),
        None,
    ));

    let tmp = tempfile::tempdir().unwrap();
    let ops = gwt_github::SpecOps::new(
        client_with(transport),
        gwt_github::Cache::new(tmp.path().to_path_buf()),
    );
    let error = ops
        .write_section(
            IssueNumber(7),
            &gwt_github::sections::SectionName("tasks".into()),
            &"A staged fixture line.\n\n".repeat(4000),
        )
        .unwrap_err();
    let requests = ops.client().transport().recorded();
    let deletes = requests
        .iter()
        .filter(|request| request.method == HttpMethod::Delete)
        .collect::<Vec<_>>();
    if let Some(reason) = reason {
        assert!(deletes.is_empty(), "{deletes:?}");
        let gwt_github::SpecOpsError::StagedCleanupIncomplete { cause, details } = error else {
            panic!("expected the original failure and cleanup details, got {error}");
        };
        assert!(
            matches!(cause.as_ref(), gwt_github::SpecOpsError::Api(_)),
            "{cause}"
        );
        assert!(
            details.contains("comment:11") && details.contains(reason),
            "{details}"
        );
    } else {
        assert!(matches!(error, gwt_github::SpecOpsError::Api(_)), "{error}");
        assert_eq!(deletes.len(), 1, "{requests:?}");
        assert!(deletes[0].url.ends_with("/issues/comments/11"));
    }
    assert_eq!(requests[5].method, HttpMethod::Post);
    let request: serde_json::Value =
        serde_json::from_str(requests[5].body.as_deref().unwrap()).unwrap();
    assert_eq!(request["variables"]["after"], "next");
}

#[test]
fn ordinary_issue_fetch_preserves_its_behavior_when_useful_comment_pages_are_available() {
    let transport = FakeTransport::new();
    let original = cleanup_fixture_issue_body();
    transport.enqueue(staged_cleanup_issue_page(
        Some(original),
        "T1",
        serde_json::json!([]),
        Some("next"),
    ));
    transport.enqueue(staged_cleanup_issue_page(
        Some("A later Issue body"),
        "T2",
        serde_json::json!([{"databaseId":11,"body":"staged fragment","updatedAt":"C1"}]),
        None,
    ));
    let client = client_with(transport);
    let FetchResult::Updated(snapshot) = client.fetch(IssueNumber(7), None).unwrap() else {
        panic!("the normal read is unconditional");
    };
    assert_eq!(snapshot.body, original);
    assert_eq!(snapshot.comments[0].id, CommentId(11));
}

#[test]
fn fetch_rejects_incomplete_comment_pagination() {
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(
        r#"{"data":{"repository":{"issue":{
        "number":4613,"comments":{"nodes":[],"pageInfo":{"hasNextPage":true,"endCursor":null}}
    }}}}"#,
    ));
    let client = client_with(transport);
    assert!(matches!(
        client.fetch(IssueNumber(4613), None),
        Err(ApiError::PartialPage { .. })
    ));
}

// -----------------------------------------------------------------------
// RED-51: fetch returns NotModified when updatedAt matches
// -----------------------------------------------------------------------
#[test]
fn red_51_fetch_returns_not_modified_on_match() {
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(
        r#"{"data":{"repository":{"issue":{"updatedAt":"T1"}}}}"#,
    ));
    let client = client_with(transport);
    let res = client
        .fetch(IssueNumber(1), Some(&UpdatedAt::new("T1")))
        .unwrap();
    assert!(matches!(res, FetchResult::NotModified));

    let requests = client.transport().recorded();
    assert_eq!(requests.len(), 1);
    let payload: serde_json::Value =
        serde_json::from_str(requests[0].body.as_deref().expect("probe body")).unwrap();
    let query = payload["query"].as_str().expect("probe query");
    assert!(graphql_mentions_field(query, "updatedAt"));
    assert!(!graphql_mentions_field(query, "body"));
    assert!(!graphql_mentions_field(query, "comments"));
    assert_issue_variables(&payload, 1);
}

#[test]
fn conditional_fetch_runs_full_query_only_after_changed_probe() {
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(
        r#"{"data":{"repository":{"issue":{"updatedAt":"T2"}}}}"#,
    ));
    transport.enqueue(ok_body(
        r#"{"data":{"repository":{"issue":{
            "number":1,"title":"changed","body":"fresh body","state":"CLOSED","updatedAt":"T2",
            "labels":{"nodes":[{"name":"bug"}]},
            "comments":{"nodes":[],"pageInfo":{"hasNextPage":false,"endCursor":null}}
        }}}}"#,
    ));
    let client = client_with(transport);

    let result = client
        .fetch(IssueNumber(1), Some(&UpdatedAt::new("T1")))
        .expect("changed conditional fetch");

    let FetchResult::Updated(snapshot) = result else {
        panic!("changed probe must return the full snapshot");
    };
    assert_eq!(snapshot.title, "changed");
    let requests = client.transport().recorded();
    assert_eq!(requests.len(), 2);
    let probe: serde_json::Value =
        serde_json::from_str(requests[0].body.as_deref().expect("probe body")).unwrap();
    let full: serde_json::Value =
        serde_json::from_str(requests[1].body.as_deref().expect("full body")).unwrap();
    let probe_query = probe["query"].as_str().expect("probe query");
    let full_query = full["query"].as_str().expect("full query");
    assert!(graphql_mentions_field(probe_query, "updatedAt"));
    assert!(!graphql_mentions_field(probe_query, "body"));
    assert!(!graphql_mentions_field(probe_query, "comments"));
    assert!(graphql_mentions_field(full_query, "body"));
    assert!(graphql_mentions_field(full_query, "comments"));
    assert_issue_variables(&probe, 1);
    assert_issue_variables(&full, 1);
}

// -----------------------------------------------------------------------
// RED-52: fetch returns NotFound when issue is null in GraphQL response
// -----------------------------------------------------------------------
#[test]
fn red_52_fetch_returns_not_found() {
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(r#"{"data":{"repository":{"issue":null}}}"#));
    let client = client_with(transport);
    let err = client.fetch(IssueNumber(9999), None).unwrap_err();
    assert!(matches!(err, ApiError::NotFound(IssueNumber(9999))));
}

#[test]
fn fetch_distinguishes_a_pull_request_from_an_issue() {
    for since in [None, Some(UpdatedAt::new("2026-04-08T00:00:00Z"))] {
        let transport = FakeTransport::new();
        transport.enqueue(ok_body(
            r#"{"data":{"repository":{"issue":{"__typename":"PullRequest","number":4122}}}}"#,
        ));
        let error = client_with(transport)
            .fetch(IssueNumber(4122), since.as_ref())
            .unwrap_err()
            .to_string();
        assert!(error.contains("PR #4122"), "{error}");
        assert!(error.contains("not an issue"), "{error}");
        assert!(error.contains("pr.view"), "{error}");
        assert!(!error.contains("GraphQL"), "{error}");
    }
}

#[test]
fn fetch_maps_graphql_missing_number_to_not_found() {
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(
        r#"{"data":{"repository":{"issue":null}},"errors":[{"type":"NOT_FOUND","path":["repository","issue"],"message":"Could not resolve to an Issue or PullRequest"}]}"#,
    ));
    let error = client_with(transport)
        .fetch(IssueNumber(9999), None)
        .unwrap_err();
    assert!(
        matches!(error, ApiError::NotFound(IssueNumber(9999))),
        "{error}"
    );
    assert!(!error.to_string().contains("pr.view"));
}

// -----------------------------------------------------------------------
// RED-53: patch_body issues a PATCH /repos/.../issues/:n with body field
// -----------------------------------------------------------------------
#[test]
fn red_53_patch_body_issues_rest_patch() {
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(
        r#"{"number":2001,"title":"T","body":"new body","state":"open","updated_at":"t","labels":[]}"#,
    ));
    let client = client_with(transport);
    let snap = client.patch_body(IssueNumber(2001), "new body").unwrap();

    let reqs = client.transport().recorded();
    let req = &reqs[0];
    assert_eq!(req.method, HttpMethod::Patch);
    assert_eq!(req.url, "https://api.github.com/repos/octo/gwt/issues/2001");
    let payload: serde_json::Value = serde_json::from_str(req.body.as_deref().unwrap()).unwrap();
    assert_eq!(payload["body"], "new body");
    assert_eq!(snap.body, "new body");
}

// -----------------------------------------------------------------------
// RED-54: patch_comment hits the comment endpoint and returns snapshot
// -----------------------------------------------------------------------
#[test]
fn red_54_patch_comment_uses_comment_endpoint() {
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(r#"{"id":777,"body":"new","updated_at":"t"}"#));
    let client = client_with(transport);
    let snap = client.patch_comment(CommentId(777), "new").unwrap();

    let reqs = client.transport().recorded();
    assert_eq!(reqs[0].method, HttpMethod::Patch);
    assert_eq!(
        reqs[0].url,
        "https://api.github.com/repos/octo/gwt/issues/comments/777"
    );
    assert_eq!(snap.id, CommentId(777));
    assert_eq!(snap.body, "new");
}

// -----------------------------------------------------------------------
// RED-55: create_comment POSTs to /repos/.../issues/:n/comments
// -----------------------------------------------------------------------
#[test]
fn red_55_create_comment_posts_to_issue_comments() {
    let transport = FakeTransport::new();
    transport.enqueue(created(r#"{"id":4500,"body":"hello","updated_at":"t"}"#));
    let client = client_with(transport);
    let snap = client.create_comment(IssueNumber(10), "hello").unwrap();

    let reqs = client.transport().recorded();
    assert_eq!(reqs[0].method, HttpMethod::Post);
    assert_eq!(
        reqs[0].url,
        "https://api.github.com/repos/octo/gwt/issues/10/comments"
    );
    assert_eq!(snap.id, CommentId(4500));
    assert_eq!(snap.body, "hello");
}

// -----------------------------------------------------------------------
// RED-56: create_issue POSTs to /repos/.../issues with title + body + labels
// -----------------------------------------------------------------------
#[test]
fn red_56_create_issue_posts_with_labels() {
    let transport = FakeTransport::new();
    transport.enqueue(created(
        r#"{"number":99,"user":{"login":"OriginalCreator"},"title":"T","body":"B","state":"open","updated_at":"t","labels":[{"name":"design"},{"name":"category-draft"}]}"#,
    ));
    let client = client_with(transport);
    let labels = vec!["design".to_string(), "category-draft".to_string()];
    let snap = client.create_issue("T", "B", &labels).unwrap();

    let reqs = client.transport().recorded();
    assert_eq!(reqs[0].method, HttpMethod::Post);
    assert_eq!(reqs[0].url, "https://api.github.com/repos/octo/gwt/issues");
    let payload: serde_json::Value =
        serde_json::from_str(reqs[0].body.as_deref().unwrap()).unwrap();
    assert_eq!(payload["title"], "T");
    assert_eq!(payload["body"], "B");
    assert_eq!(payload["labels"][0], "design");
    assert_eq!(payload["labels"][1], "category-draft");
    assert_eq!(snap.number, IssueNumber(99));
    assert_eq!(snap.author_login.as_deref(), Some("OriginalCreator"));
    assert_eq!(snap.labels, labels);
}

// -----------------------------------------------------------------------
// RED-57: set_labels PATCHes the issue with the labels field
// -----------------------------------------------------------------------
#[test]
fn red_57_set_labels_patches_labels_only() {
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(
        r#"{"number":5,"title":"T","body":"B","state":"open","updated_at":"t","labels":[{"name":"design"},{"name":"category-done"}]}"#,
    ));
    let client = client_with(transport);
    let labels = vec!["design".to_string(), "category-done".to_string()];
    let snap = client.set_labels(IssueNumber(5), &labels).unwrap();

    let reqs = client.transport().recorded();
    assert_eq!(reqs[0].method, HttpMethod::Patch);
    let payload: serde_json::Value =
        serde_json::from_str(reqs[0].body.as_deref().unwrap()).unwrap();
    assert!(payload.get("body").is_none());
    assert_eq!(payload["labels"][0], "design");
    assert_eq!(snap.labels, labels);
}

// -----------------------------------------------------------------------
// RED-58: set_state sends state: "closed"
// -----------------------------------------------------------------------
#[test]
fn red_58_set_state_closed_sends_state_field() {
    let transport = FakeTransport::new();
    let client = client_with(transport);
    for (reason, expected) in [
        (IssueCloseReason::Completed, "completed"),
        (IssueCloseReason::NotPlanned, "not_planned"),
    ] {
        client.transport().enqueue(ok_body(
            r#"{"number":5,"title":"T","body":"B","state":"closed","updated_at":"t","labels":[]}"#,
        ));
        let snap = client
            .set_state(IssueNumber(5), IssueState::Closed, Some(reason))
            .unwrap();
        let requests = client.transport().recorded();
        let request = requests.last().unwrap();
        assert_eq!(request.method, HttpMethod::Patch);
        let payload: serde_json::Value =
            serde_json::from_str(request.body.as_deref().unwrap()).unwrap();
        assert_eq!(
            payload,
            serde_json::json!({"state": "closed", "state_reason": expected})
        );
        assert_eq!(snap.state, IssueState::Closed);
    }

    client.transport().enqueue(ok_body(
        r#"{"number":5,"title":"T","body":"B","state":"open","updated_at":"t","labels":[]}"#,
    ));
    let reopened = client
        .set_state(IssueNumber(5), IssueState::Open, None)
        .unwrap();
    let requests = client.transport().recorded();
    let payload: serde_json::Value =
        serde_json::from_str(requests[2].body.as_deref().unwrap()).unwrap();
    assert_eq!(payload, serde_json::json!({"state": "open"}));
    assert_eq!(reopened.state, IssueState::Open);
}

#[test]
fn set_state_duplicate_sends_resolved_issue_id() {
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(r#"{"number":9,"id":5488322131}"#));
    transport.enqueue(ok_body(r#"{"number":5,"state":"closed"}"#));
    let client = client_with(transport);
    let snap = client
        .set_state(
            IssueNumber(5),
            IssueState::Closed,
            Some(IssueCloseReason::Duplicate(IssueNumber(9))),
        )
        .unwrap();

    let requests = client.transport().recorded();
    let [lookup, patch] = requests.as_slice() else {
        panic!("expected one lookup and one PATCH, got {requests:?}");
    };
    assert_eq!(lookup.method, HttpMethod::Get);
    assert!(lookup.url.ends_with("/repos/octo/gwt/issues/9"));
    assert_eq!(patch.method, HttpMethod::Patch);
    assert!(patch.url.ends_with("/repos/octo/gwt/issues/5"));
    let payload: serde_json::Value = serde_json::from_str(patch.body.as_deref().unwrap()).unwrap();
    assert_eq!(
        payload,
        serde_json::json!({"state": "closed", "state_reason": "duplicate", "duplicate_issue_id": 5_488_322_131_u64})
    );
    assert_eq!(snap.state, IssueState::Closed);
}

#[test]
fn set_state_duplicate_refuses_unresolved_issue_id_before_patch() {
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(r#"{"number":9}"#));
    let client = client_with(transport);
    assert!(client
        .set_state(
            IssueNumber(5),
            IssueState::Closed,
            Some(IssueCloseReason::Duplicate(IssueNumber(9))),
        )
        .is_err());
    let requests = client.transport().recorded();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, HttpMethod::Get);
}

// -----------------------------------------------------------------------
// RED-59: list_spec_issues issues one GraphQL call and filters locally
// -----------------------------------------------------------------------
#[test]
fn red_59_list_spec_issues_graphql_single_call() {
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(
        r#"{"data":{"repository":{"issues":{"nodes":[
            {"number":3,"title":"c","body":"<!-- gwt-spec id=3 version=1 -->","state":"OPEN","updatedAt":"t3","labels":{"nodes":[]}},
            {"number":2,"title":"b","body":"ordinary","state":"OPEN","updatedAt":"t2","labels":{"nodes":[]}}
        ],"pageInfo":{"hasNextPage":false,"endCursor":null}}}}}"#,
    ));
    let client = client_with(transport);
    let list = client
        .list_spec_issues(&SpecListFilter { state: None })
        .unwrap();

    let reqs = client.transport().recorded();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].url, "https://api.github.com/graphql");

    assert_eq!(list.len(), 1);
    assert_eq!(list[0].number, IssueNumber(3));
    assert_eq!(list[0].title, "c");
}

#[test]
fn spec_list_paginates_past_plain_issues_and_ignores_quoted_headers() {
    let transport = FakeTransport::new();
    let mut plain = owner_issue(1, &[]);
    plain["body"] = serde_json::json!("Example: <!-- gwt-spec id=1 version=1 -->");
    transport.enqueue(owner_page(vec![plain], true, Some("next")));
    let mut spec = owner_issue(3, &[]);
    spec["body"] = serde_json::json!("<!-- GWT_SPEC_ID:#3 -->");
    transport.enqueue(owner_page(vec![spec], false, None));
    let client = client_with(transport);
    let list = client
        .list_spec_issues(&SpecListFilter {
            state: Some(IssueState::Open),
        })
        .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].number, IssueNumber(3));
    let requests = client.transport().recorded();
    let query: serde_json::Value =
        serde_json::from_str(requests[1].body.as_deref().unwrap()).unwrap();
    assert_eq!(query["variables"]["after"], "next");
    assert_eq!(query["variables"]["states"][0], "OPEN");
}

// -----------------------------------------------------------------------
// RED-60: 422 with "body is too long" maps to BodyTooLarge
// -----------------------------------------------------------------------
#[test]
fn red_60_422_body_too_long_maps_to_body_too_large() {
    let transport = FakeTransport::new();
    transport.enqueue(HttpResponse {
        status: 422,
        headers: Vec::new(),
        body: r#"{"message":"Validation Failed","errors":[{"resource":"Issue","code":"custom","message":"body is too long"}]}"#
            .to_string(),
    });
    let client = client_with(transport);
    let err = client.patch_body(IssueNumber(1), "huge").unwrap_err();
    assert!(matches!(err, ApiError::BodyTooLarge));
}

// -----------------------------------------------------------------------
// RED-61: 403 with "rate limit" maps to RateLimited
// -----------------------------------------------------------------------
#[test]
fn red_61_403_rate_limit_maps_to_rate_limited() {
    let transport = FakeTransport::new();
    transport.enqueue(HttpResponse {
        status: 403,
        headers: Vec::new(),
        body: r#"{"message":"API rate limit exceeded"}"#.to_string(),
    });
    let client = client_with(transport);
    let err = client.patch_body(IssueNumber(1), "x").unwrap_err();
    assert!(matches!(err, ApiError::RateLimited { .. }));
}

// -----------------------------------------------------------------------
// RED-62: 401 maps to Unauthorized
// -----------------------------------------------------------------------
#[test]
fn red_62_401_maps_to_unauthorized() {
    let transport = FakeTransport::new();
    transport.enqueue(HttpResponse {
        status: 401,
        headers: Vec::new(),
        body: r#"{"message":"Bad credentials"}"#.to_string(),
    });
    let client = client_with(transport);
    let err = client.patch_body(IssueNumber(1), "x").unwrap_err();
    assert!(matches!(err, ApiError::Unauthorized));
}

// -----------------------------------------------------------------------
// RED-63: transport error propagates as Network
// -----------------------------------------------------------------------
#[test]
fn red_63_transport_error_is_network() {
    let transport = FakeTransport::new();
    // No canned response -> FakeTransport returns HttpError::Transport.
    let client = client_with(transport);
    let err = client.patch_body(IssueNumber(1), "x").unwrap_err();
    assert!(matches!(err, ApiError::Network(_)));
}

fn owner_deadline() -> ResolutionDeadline {
    ResolutionDeadline::new(Duration::from_secs(1), Duration::from_secs(5))
}

fn owner_issue(number: u64, labels: &[&str]) -> serde_json::Value {
    serde_json::json!({
        "number": number,
        "title": format!("Owner {number}"),
        "body": format!("body {number}"),
        "state": if number.is_multiple_of(2) { "CLOSED" } else { "OPEN" },
        "updatedAt": format!("2026-07-14T00:00:{:02}Z", number % 60),
        "labels": {
            "totalCount": labels.len(),
            "nodes": labels.iter().map(|name| serde_json::json!({"name": name})).collect::<Vec<_>>()
        }
    })
}

fn owner_page(nodes: Vec<serde_json::Value>, has_next: bool, cursor: Option<&str>) -> HttpResponse {
    ok_body(
        &serde_json::json!({
            "data": { "repository": { "issues": {
                "nodes": nodes,
                "pageInfo": { "hasNextPage": has_next, "endCursor": cursor }
            }}}
        })
        .to_string(),
    )
}

#[test]
fn owner_list_issues_reads_every_page_and_uses_issue_only_connection() {
    let transport = FakeTransport::new();
    transport.enqueue(owner_page(
        (1..=100).map(|number| owner_issue(number, &[])).collect(),
        true,
        Some("cursor-100"),
    ));
    let mut spec = owner_issue(101, &[]);
    spec["body"] = serde_json::json!("<!-- gwt-spec id=101 version=1 -->");
    transport.enqueue(owner_page(vec![spec], false, None));
    let client = client_with(transport);
    let collection = client
        .list_issues(&RepositoryIdentity::gwt_upstream(), &owner_deadline())
        .expect("complete issue corpus");
    assert_eq!(collection.items().len(), 101);
    assert_eq!(collection.items()[100].kind, RepositoryIssueKind::Spec);
    assert!(!collection.generation().as_str().is_empty());

    let requests = client.transport().recorded();
    assert_eq!(requests.len(), 2);
    let first: serde_json::Value =
        serde_json::from_str(requests[0].body.as_deref().expect("first body")).unwrap();
    let second: serde_json::Value =
        serde_json::from_str(requests[1].body.as_deref().expect("second body")).unwrap();
    assert_eq!(first["variables"]["owner"], "akiojin");
    assert_eq!(first["variables"]["repo"], "gwt");
    assert!(first["variables"]["after"].is_null());
    assert_eq!(second["variables"]["after"], "cursor-100");
    let query = first["query"].as_str().expect("query");
    assert!(query.contains("issues("));
    assert!(query.contains("totalCount"));
    assert!(!query.contains("pullRequests"));
}

#[test]
fn owner_issue_generation_is_stable_and_tracks_corpus_content() {
    let baseline = owner_issue(1, &["design"]);
    let identical = baseline.clone();
    let mut body_changed = baseline.clone();
    body_changed["body"] = serde_json::json!("changed body");
    let mut state_changed = baseline.clone();
    state_changed["state"] = serde_json::json!("CLOSED");
    let mut label_membership_changed = baseline.clone();
    label_membership_changed["labels"]["totalCount"] = serde_json::json!(2);
    label_membership_changed["labels"]["nodes"] =
        serde_json::json!([{"name":"design"},{"name":"bug"}]);

    let transport = FakeTransport::new();
    for issue in [
        baseline,
        identical,
        body_changed,
        state_changed,
        label_membership_changed,
    ] {
        transport.enqueue(owner_page(vec![issue], false, None));
    }
    let client = client_with(transport);
    let generations = (0..5)
        .map(|_| {
            client
                .list_issues(&RepositoryIdentity::gwt_upstream(), &owner_deadline())
                .expect("complete issue corpus")
                .generation()
                .as_str()
                .to_string()
        })
        .collect::<Vec<_>>();

    assert_eq!(generations[0], generations[1]);
    for changed in &generations[2..] {
        assert_ne!(generations[0], *changed);
    }
}

#[test]
fn owner_issue_listing_rejects_truncated_nested_labels() {
    let transport = FakeTransport::new();
    let mut issue = owner_issue(1, &["design"]);
    issue["labels"]["totalCount"] = serde_json::json!(101);
    transport.enqueue(owner_page(vec![issue], false, None));
    let client = client_with(transport);

    let error = client
        .list_issues(&RepositoryIdentity::gwt_upstream(), &owner_deadline())
        .expect_err("truncated labels must taint the owner corpus");

    assert!(matches!(error, ApiError::PartialPage { .. }));
}

#[test]
fn owner_issue_listing_preserves_completed_pages_for_truncated_nested_labels() {
    let transport = FakeTransport::new();
    transport.enqueue(owner_page(vec![owner_issue(1, &[])], true, Some("next")));
    let mut truncated = owner_issue(2, &["design"]);
    truncated["labels"]["totalCount"] = serde_json::json!(2);
    transport.enqueue(owner_page(vec![truncated], false, None));
    let client = client_with(transport);

    let error = client
        .list_issues(&RepositoryIdentity::gwt_upstream(), &owner_deadline())
        .expect_err("truncated labels must preserve completed page count");

    assert_eq!(
        error,
        ApiError::PartialPage {
            operation: "list owner issues".to_string(),
            completed_pages: 1,
        }
    );
}

#[test]
fn owner_list_comments_reads_more_than_one_hundred() {
    let transport = FakeTransport::new();
    let comments = (1..=100)
        .map(|id| {
            serde_json::json!({
                "databaseId": id,
                "body": format!("comment {id}"),
                "updatedAt": "2026-07-14T00:00:00Z",
                "author": {"login":"akiojin","__typename":"User"},
                "authorAssociation":"OWNER"
            })
        })
        .collect::<Vec<_>>();
    transport.enqueue(ok_body(
        &serde_json::json!({"data":{"repository":{"issue":{"comments":{
            "nodes": comments,
            "pageInfo":{"hasNextPage":true,"endCursor":"comment-100"}
        }}}}})
        .to_string(),
    ));
    transport.enqueue(ok_body(
        &serde_json::json!({"data":{"repository":{"issue":{"comments":{
            "nodes":[{
                "databaseId":101,
                "body":"comment 101",
                "updatedAt":"2026-07-14T00:00:01Z",
                "author":{"login":"akiojin","__typename":"User"},
                "authorAssociation":"OWNER"
            }],
            "pageInfo":{"hasNextPage":false,"endCursor":null}
        }}}}})
        .to_string(),
    ));
    let client = client_with(transport);
    let collection = client
        .list_comments(
            &RepositoryIdentity::gwt_upstream(),
            IssueNumber(42),
            &owner_deadline(),
        )
        .expect("complete comment corpus");
    assert_eq!(collection.items().len(), 101);
    assert_eq!(client.transport().recorded().len(), 2);
}

#[test]
fn owner_list_comments_preserves_comment_actor_identity() {
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(
        &serde_json::json!({"data":{"repository":{"issue":{"comments":{
            "nodes":[{
                "databaseId":501,
                "body":"resolution marker",
                "updatedAt":"2026-07-14T00:00:01Z",
                "author":{"login":"akiojin","__typename":"User"},
                "authorAssociation":"OWNER"
            }],
            "pageInfo":{"hasNextPage":false,"endCursor":null}
        }}}}})
        .to_string(),
    ));
    let client = client_with(transport);

    let collection = client
        .list_comments(
            &RepositoryIdentity::gwt_upstream(),
            IssueNumber(42),
            &owner_deadline(),
        )
        .expect("complete comment corpus");

    let comment = &collection.items()[0];
    assert_eq!(comment.author_login.as_deref(), Some("akiojin"));
    assert_eq!(comment.author_type, Some(RepositoryActorType::User));
    assert_eq!(
        comment.author_association,
        Some(RepositoryAuthorAssociation::Owner)
    );
    let request = &client.transport().recorded()[0];
    let request_body = request.body.as_deref().expect("GraphQL request body");
    assert!(request_body.contains("authorAssociation"));
    assert!(request_body.contains("__typename"));
    assert!(request_body.contains("login"));
}

#[test]
fn owner_list_comments_preserves_unattributed_or_unknown_actor_identity() {
    let cases = [
        (
            serde_json::json!({
            "databaseId":501,
            "body":"resolution marker",
            "updatedAt":"2026-07-14T00:00:01Z",
            "authorAssociation":"OWNER"
            }),
            None,
            Some(RepositoryAuthorAssociation::Owner),
        ),
        (
            serde_json::json!({
            "databaseId":501,
            "body":"resolution marker",
            "updatedAt":"2026-07-14T00:00:01Z",
            "author":{"login":"akiojin","__typename":"UnknownActor"},
            "authorAssociation":"OWNER"
            }),
            Some(RepositoryActorType::Unknown("UnknownActor".to_string())),
            Some(RepositoryAuthorAssociation::Owner),
        ),
        (
            serde_json::json!({
            "databaseId":501,
            "body":"resolution marker",
            "updatedAt":"2026-07-14T00:00:01Z",
            "author":{"login":"akiojin","__typename":"User"},
            "authorAssociation":"UNKNOWN"
            }),
            Some(RepositoryActorType::User),
            Some(RepositoryAuthorAssociation::Unknown("UNKNOWN".to_string())),
        ),
    ];

    for (node, expected_type, expected_association) in cases {
        let transport = FakeTransport::new();
        transport.enqueue(ok_body(
            &serde_json::json!({"data":{"repository":{"issue":{"comments":{
                "nodes":[node],
                "pageInfo":{"hasNextPage":false,"endCursor":null}
            }}}}})
            .to_string(),
        ));
        let comments = client_with(transport)
            .list_comments(
                &RepositoryIdentity::gwt_upstream(),
                IssueNumber(42),
                &owner_deadline(),
            )
            .expect("untrusted actor must not abort unrelated comments");
        assert_eq!(comments.items()[0].author_type, expected_type);
        assert_eq!(comments.items()[0].author_association, expected_association);
    }
}

#[test]
fn owner_pagination_rejects_missing_and_repeated_cursors_as_partial() {
    for cursor in [None, Some("same-cursor")] {
        let transport = FakeTransport::new();
        transport.enqueue(owner_page(vec![owner_issue(1, &[])], true, cursor));
        if cursor.is_some() {
            transport.enqueue(owner_page(
                vec![owner_issue(2, &[])],
                true,
                Some("same-cursor"),
            ));
        }
        let client = client_with(transport);
        let error = client
            .list_issues(&RepositoryIdentity::gwt_upstream(), &owner_deadline())
            .expect_err("invalid cursor must not produce a partial collection");
        assert!(matches!(error, ApiError::PartialPage { .. }));
    }
}

#[test]
fn owner_list_comments_rejects_invalid_required_identity_fields() {
    let cases = [
        (0, "2026-07-14T00:00:01Z"),
        (501, "not-rfc3339"),
        (501, "2026-07-14Q00:00:01Z"),
    ];

    for (id, updated_at) in cases {
        let transport = FakeTransport::new();
        transport.enqueue(ok_body(
            &serde_json::json!({"data":{"repository":{"issue":{"comments":{
                "nodes":[{
                    "databaseId":id,
                    "body":"resolution marker",
                    "updatedAt":updated_at,
                    "author":{"login":"akiojin","__typename":"User"},
                    "authorAssociation":"OWNER"
                }],
                "pageInfo":{"hasNextPage":false,"endCursor":null}
            }}}}})
            .to_string(),
        ));

        let error = client_with(transport)
            .list_comments(
                &RepositoryIdentity::gwt_upstream(),
                IssueNumber(42),
                &owner_deadline(),
            )
            .expect_err("malformed required comment identity must fail closed");

        assert!(matches!(error, ApiError::Parse { .. }));
    }
}

#[test]
fn expired_owner_deadline_performs_no_http_request() {
    let client = client_with(FakeTransport::new());
    let deadline = ResolutionDeadline::at(
        // test-hygiene: allow-wall-clock-deadline An already-expired instant exercises the real expiry comparison; nothing waits on it.
        Instant::now() - Duration::from_secs(1),
        Duration::from_secs(1),
    );
    let error = client
        .list_issues(&RepositoryIdentity::gwt_upstream(), &deadline)
        .expect_err("expired deadline");
    assert!(matches!(error, ApiError::Timeout { .. }));
    assert!(client.transport().recorded().is_empty());
}

#[test]
fn expired_owner_deadline_rejects_auth_before_spawning_gh() {
    let deadline = ResolutionDeadline::at(
        // test-hygiene: allow-wall-clock-deadline An already-expired instant exercises the real expiry comparison; nothing waits on it.
        Instant::now() - Duration::from_secs(1),
        Duration::from_secs(1),
    );

    let error = match HttpIssueClient::from_gh_auth_with_deadline("akiojin", "gwt", &deadline) {
        Err(error) => error,
        Ok(_) => panic!("expired auth deadline must fail"),
    };

    assert!(matches!(error, ApiError::Timeout { .. }));
}

#[test]
fn owner_mutations_are_explicitly_targeted_and_close_is_read_back() {
    let transport = FakeTransport::new();
    transport.enqueue(created(
        r#"{"id":501,"body":"occurrence","updated_at":"2026-07-14T00:00:00Z","user":{"login":"akiojin","type":"User"},"author_association":"OWNER"}"#,
    ));
    transport.enqueue(ok_body(
        r#"{"data":{"repository":{"issue":{"comments":{"nodes":[{"databaseId":501,"body":"occurrence","updatedAt":"2026-07-14T00:00:01Z","author":{"login":"akiojin","__typename":"User"},"authorAssociation":"OWNER"}],"pageInfo":{"hasNextPage":false,"endCursor":null}}}}}}"#,
    ));
    transport.enqueue(created(
        r#"{"number":88,"title":"Created","body":"Body","state":"open","updated_at":"2026-07-14T00:00:00Z","labels":[]}"#,
    ));
    transport.enqueue(ok_body(
        r#"{"data":{"repository":{"issue":{"number":88,"title":"Created","body":"Body","state":"OPEN","updatedAt":"2026-07-14T00:00:01Z","labels":{"totalCount":0,"nodes":[]}}}}}"#,
    ));
    transport.enqueue(ok_body(
        r#"{"number":88,"title":"Created","body":"Body","state":"closed","updated_at":"2026-07-14T00:00:01Z","labels":[]}"#,
    ));
    transport.enqueue(ok_body(
        r#"{"data":{"repository":{"issue":{"number":88,"title":"Created","body":"Body","state":"CLOSED","updatedAt":"2026-07-14T00:00:01Z","labels":{"totalCount":0,"nodes":[]}}}}}"#,
    ));
    let client = client_with(transport);
    let repository = RepositoryIdentity::gwt_upstream();
    client
        .create_owner_comment(
            &repository,
            IssueNumber(42),
            "occurrence",
            &owner_deadline(),
        )
        .expect("create comment");
    let created = client
        .create_owner_issue(
            &repository,
            &CreateRepositoryIssue {
                title: "Created".to_string(),
                body: "Body".to_string(),
                labels: Vec::new(),
            },
            &owner_deadline(),
        )
        .expect("create issue");
    assert_eq!(created.number, IssueNumber(88));
    let closed = client
        .close_issue_verified(&repository, IssueNumber(88), &owner_deadline())
        .expect("verified close");
    assert_eq!(closed.state, IssueState::Closed);

    let requests = client.transport().recorded();
    assert_eq!(requests.len(), 6);
    assert_eq!(
        requests[0].url,
        "https://api.github.com/repos/akiojin/gwt/issues/42/comments"
    );
    assert_eq!(
        requests[2].url,
        "https://api.github.com/repos/akiojin/gwt/issues"
    );
    assert_eq!(requests[1].url, "https://api.github.com/graphql");
    assert_eq!(requests[3].url, "https://api.github.com/graphql");
    assert_eq!(requests[4].method, HttpMethod::Patch);
    assert_eq!(requests[5].url, "https://api.github.com/graphql");
}

#[test]
fn owner_create_requires_authoritative_readback_match() {
    let transport = FakeTransport::new();
    transport.enqueue(created(
        r#"{"id":501,"body":"occurrence","updated_at":"2026-07-14T00:00:00Z","user":{"login":"akiojin","type":"User"},"author_association":"OWNER"}"#,
    ));
    transport.enqueue(ok_body(
        r#"{"data":{"repository":{"issue":{"comments":{"nodes":[],"pageInfo":{"hasNextPage":false,"endCursor":null}}}}}}"#,
    ));
    let client = client_with(transport);

    let error = client
        .create_owner_comment(
            &RepositoryIdentity::gwt_upstream(),
            IssueNumber(42),
            "occurrence",
            &owner_deadline(),
        )
        .expect_err("missing readback must fail closed");

    assert!(matches!(
        error,
        OwnerMutationError::RemoteOutcomeUnknown(ApiError::Parse { .. })
    ));
}

#[test]
fn owner_mutation_failures_expose_submission_certainty() {
    let input = CreateRepositoryIssue {
        title: "Created".to_string(),
        body: "Body".to_string(),
        labels: Vec::new(),
    };
    let cases = [
        (
            Some(HttpResponse {
                status: 422,
                headers: Vec::new(),
                body: r#"{"message":"body is too long"}"#.to_string(),
            }),
            "pre-submit",
        ),
        (
            Some(HttpResponse {
                status: 503,
                headers: Vec::new(),
                body: r#"{"message":"Service unavailable"}"#.to_string(),
            }),
            "unknown",
        ),
        (None, "unknown"),
    ];
    for (response, expected) in cases {
        let transport = FakeTransport::new();
        if let Some(response) = response {
            transport.enqueue(response);
        }
        let client = client_with(transport);
        let error = client
            .create_owner_issue(
                &RepositoryIdentity::gwt_upstream(),
                &input,
                &owner_deadline(),
            )
            .expect_err("mutation failure");
        match expected {
            "pre-submit" => assert!(matches!(
                error,
                OwnerMutationError::PreSubmit(ApiError::BodyTooLarge)
            )),
            "unknown" => assert!(matches!(
                error,
                OwnerMutationError::RemoteOutcomeUnknown(ApiError::Network(_))
            )),
            _ => unreachable!(),
        }
    }
}

struct PreSubmitTimeoutTransport;

impl HttpTransport for PreSubmitTimeoutTransport {
    fn execute(&self, _request: HttpRequest) -> Result<HttpResponse, HttpError> {
        panic!("owner mutation must use the deadline-aware transport method")
    }

    fn execute_with_deadline(
        &self,
        _request: HttpRequest,
        _deadline: &ResolutionDeadline,
    ) -> Result<HttpResponse, HttpError> {
        Err(HttpError::PreSubmitTimeout(
            "deadline expired before request submission".to_string(),
        ))
    }
}

#[test]
fn owner_mutation_preserves_a_known_pre_submit_transport_timeout() {
    let client = HttpIssueClient::with_transport(
        PreSubmitTimeoutTransport,
        "test-token".to_string(),
        "akiojin",
        "gwt",
    );
    let error = client
        .create_owner_issue(
            &RepositoryIdentity::gwt_upstream(),
            &CreateRepositoryIssue {
                title: "Created".to_string(),
                body: "Body".to_string(),
                labels: Vec::new(),
            },
            &owner_deadline(),
        )
        .expect_err("known pre-submit timeout");

    assert!(matches!(
        error,
        OwnerMutationError::PreSubmit(ApiError::Timeout { .. })
    ));
}

#[test]
fn owner_mutation_classifies_connection_refusal_as_pre_submit_network_failure() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("reserve loopback port");
    let address = listener.local_addr().expect("loopback address");
    drop(listener);
    let client = HttpIssueClient::with_transport(
        ReqwestTransport::new().expect("reqwest transport"),
        "test-token".to_string(),
        "akiojin",
        "gwt",
    )
    .with_test_endpoints(
        format!("http://{address}"),
        format!("http://{address}/graphql"),
        true,
    )
    .expect("loopback endpoints");

    // Windows can take about two seconds to report a refused connection.
    // Let that error arrive within the total budget instead of racing the
    // shared helper's one-second connect timeout.
    let deadline = ResolutionDeadline::new(Duration::from_secs(5), Duration::from_secs(5));
    let error = client
        .create_owner_issue(
            &RepositoryIdentity::gwt_upstream(),
            &CreateRepositoryIssue {
                title: "Created".to_string(),
                body: "Body".to_string(),
                labels: Vec::new(),
            },
            &deadline,
        )
        .expect_err("connection refusal must be pre-submit");

    assert!(
        matches!(error, OwnerMutationError::PreSubmit(ApiError::Network(_))),
        "{error:?}"
    );
}

/// Blocks until the caller's deadline has provably expired.
///
/// SPEC #4551 T-030, mechanism (A). The predicate is the deadline's own
/// absolute expiry, not a wall-clock constant chosen to be larger than
/// another wall-clock constant, so a saturated runner can stall this thread
/// for any length of time and the ordering the caller asserts still holds.
/// [`ResolutionDeadline::remaining`] treats a zero remainder as expired, so
/// waiting until `checked_duration_since` yields `None` leaves the deadline
/// strictly past.
fn wait_until_the_deadline_has_expired(deadline: &ResolutionDeadline) {
    let expires_at = deadline.expires_at();
    while let Some(remaining) = expires_at.checked_duration_since(Instant::now()) {
        std::thread::sleep(remaining);
    }
}

/// Answers successfully, but only once the caller's deadline is already past.
///
/// Prefer this shape over "sleep a little and hope the deadline was shorter"
/// whenever a test needs a response that arrives too late: it makes the
/// lateness an observed fact instead of a race between two constants.
struct LateResponseTransport;

impl HttpTransport for LateResponseTransport {
    fn execute(&self, _request: HttpRequest) -> Result<HttpResponse, HttpError> {
        panic!("owner reads must use the deadline-aware transport method")
    }

    fn execute_with_deadline(
        &self,
        _request: HttpRequest,
        deadline: &ResolutionDeadline,
    ) -> Result<HttpResponse, HttpError> {
        wait_until_the_deadline_has_expired(deadline);
        Ok(owner_page(Vec::new(), false, None))
    }
}

/// The deadline the [`LateResponseTransport`] tests hand the client. Its value
/// only bounds how long they take; the transport waits it out either way.
fn late_response_deadline() -> ResolutionDeadline {
    ResolutionDeadline::new(Duration::from_millis(100), Duration::from_millis(100))
}

#[test]
fn owner_read_rejects_a_response_returned_after_the_absolute_deadline() {
    let client = HttpIssueClient::with_transport(
        LateResponseTransport,
        "test-token".to_string(),
        "akiojin",
        "gwt",
    );

    let error = client
        .list_issues(
            &RepositoryIdentity::gwt_upstream(),
            &late_response_deadline(),
        )
        .expect_err("late owner response");

    assert!(matches!(error, ApiError::Timeout { .. }));
}

#[test]
fn reqwest_owner_read_stops_within_the_absolute_deadline_when_response_stalls() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener");
    let address = listener.local_addr().expect("loopback address");
    // The server never answers. It holds the connection until the client has
    // returned, so only the client's own deadline can end the read.
    const STALL: Duration = Duration::from_secs(30);
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let _stream = accept_loopback(&listener);
        // test-hygiene: allow-wall-clock-deadline Release a stuck fixture if the client never returns; never decides success.
        let _ = release_rx.recv_timeout(STALL);
    });
    let client = HttpIssueClient::with_transport(
        ReqwestTransport::new().expect("reqwest transport"),
        "test-token".to_string(),
        "akiojin",
        "gwt",
    )
    .with_test_endpoints(
        format!("http://{address}"),
        format!("http://{address}/graphql"),
        true,
    )
    .expect("loopback endpoints");
    let deadline = ResolutionDeadline::new(Duration::from_millis(100), Duration::from_millis(100));
    let started = Instant::now();

    let result = client.list_issues(&RepositoryIdentity::gwt_upstream(), &deadline);
    let elapsed = started.elapsed();
    let _ = release_tx.send(());
    server.join().expect("stalled loopback server");

    let error = result.expect_err("stalled owner response");
    assert!(matches!(error, ApiError::Timeout { .. }));
    assert!(
        // test-hygiene: allow-wall-clock-deadline the deadline engaged iff the read returned before the server's own stall; stop latency is not asserted
        elapsed < STALL / 2,
        "the read waited for the stalled server: {elapsed:?}"
    );
}

#[test]
fn owner_mutation_marks_a_response_returned_after_the_deadline_as_remote_unknown() {
    let client = HttpIssueClient::with_transport(
        LateResponseTransport,
        "test-token".to_string(),
        "akiojin",
        "gwt",
    );

    let error = client
        .create_owner_issue(
            &RepositoryIdentity::gwt_upstream(),
            &CreateRepositoryIssue {
                title: "Created".to_string(),
                body: "Body".to_string(),
                labels: Vec::new(),
            },
            &late_response_deadline(),
        )
        .expect_err("late mutation response");

    assert!(matches!(
        error,
        OwnerMutationError::RemoteOutcomeUnknown(ApiError::Timeout { .. })
    ));
}

#[test]
fn owner_graphql_and_http_failures_keep_typed_classification() {
    let cases = [
        (
            HttpResponse {
                status: 429,
                headers: Vec::new(),
                body: r#"{"message":"Too many requests"}"#.to_string(),
            },
            "rate-limit",
        ),
        (
            ok_body(
                r#"{"errors":[{"message":"API rate limit exceeded","extensions":{"type":"RATE_LIMITED"}}]}"#,
            ),
            "rate-limit",
        ),
        (
            ok_body(
                r#"{"errors":[{"message":"Bad credentials","extensions":{"code":"UNAUTHORIZED"}}]}"#,
            ),
            "auth",
        ),
        (
            HttpResponse {
                status: 503,
                headers: Vec::new(),
                body: r#"{"message":"Service unavailable"}"#.to_string(),
            },
            "network",
        ),
    ];
    for (response, expected) in cases {
        let transport = FakeTransport::new();
        transport.enqueue(response);
        let client = client_with(transport);
        let error = client
            .list_issues(&RepositoryIdentity::gwt_upstream(), &owner_deadline())
            .expect_err("typed remote failure");
        match expected {
            "rate-limit" => assert!(matches!(error, ApiError::RateLimited { .. })),
            "auth" => assert!(matches!(error, ApiError::Unauthorized)),
            "network" => assert!(matches!(error, ApiError::Network(_))),
            _ => unreachable!(),
        }
    }
}

#[test]
fn owner_pagination_propagates_one_absolute_deadline_to_every_request() {
    let transport = FakeTransport::new();
    transport.enqueue(owner_page(vec![owner_issue(1, &[])], true, Some("next")));
    transport.enqueue(owner_page(vec![owner_issue(2, &[])], false, None));
    let client = client_with(transport);
    let deadline = owner_deadline();

    client
        .list_issues(&RepositoryIdentity::gwt_upstream(), &deadline)
        .expect("complete issue corpus");

    assert_eq!(
        client.transport().recorded_deadlines(),
        vec![deadline.expires_at(), deadline.expires_at()]
    );
}

#[test]
fn owner_history_lookups_parse_pull_request_release_and_commit_comparison() {
    let base = "a".repeat(40);
    let head = "c".repeat(40);
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(
        r#"{"number":7,"merged":true,"merge_commit_sha":"abc123","merged_at":"2026-07-01T00:00:00Z"}"#,
    ));
    transport.enqueue(ok_body(
        r#"{"tag_name":"v9.66.0","target_commitish":"abc123","published_at":"2026-07-02T00:00:00Z"}"#,
    ));
    transport.enqueue(ok_body(
        &serde_json::json!({
            "status":"ahead",
            "ahead_by":2,
            "behind_by":0,
            "base_commit":{"sha":base},
            "merge_base_commit":{"sha":base},
            "commits":[{"sha":"b".repeat(40)},{"sha":head}]
        })
        .to_string(),
    ));
    let client = client_with(transport);
    let repository = RepositoryIdentity::gwt_upstream();
    let pull = client
        .fetch_merged_pull_request(&repository, IssueNumber(7), &owner_deadline())
        .expect("pull request")
        .expect("merged pull request");
    assert_eq!(pull.merge_commit_sha, "abc123");
    let release = client
        .fetch_release_by_tag(&repository, "v9.66.0", &owner_deadline())
        .expect("release")
        .expect("published release");
    assert_eq!(release.target_commitish, "abc123");
    let comparison = client
        .compare_commits(&repository, &base, &head, &owner_deadline())
        .expect("comparison");
    assert_eq!(comparison.status, CommitComparisonStatus::Ahead);
    assert_eq!(comparison.ahead_by, 2);
    assert_eq!(comparison.base_commit_sha, base);
    assert_eq!(comparison.merge_base_commit_sha, base);
    assert_eq!(comparison.head_commit_sha, head);
}

#[test]
fn owner_comparison_derives_identical_head_from_resolved_base() {
    let commit = "a".repeat(40);
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(
        &serde_json::json!({
            "status":"identical",
            "ahead_by":0,
            "behind_by":0,
            "base_commit":{"sha":commit},
            "merge_base_commit":{"sha":commit},
            "commits":[]
        })
        .to_string(),
    ));

    let comparison = client_with(transport)
        .compare_commits(
            &RepositoryIdentity::gwt_upstream(),
            &commit,
            &commit,
            &owner_deadline(),
        )
        .expect("identical comparison");

    assert_eq!(comparison.head_commit_sha, commit);
}

#[test]
fn owner_comparison_rejects_non_full_resolved_commit_identities() {
    let valid_base = "a".repeat(40);
    let valid_merge_base = "b".repeat(40);
    let valid_head = "c".repeat(40);
    let cases = [
        (
            "short-base".to_string(),
            valid_merge_base.clone(),
            valid_head.clone(),
        ),
        (
            valid_base.clone(),
            "short-merge-base".to_string(),
            valid_head.clone(),
        ),
        (
            valid_base.clone(),
            valid_merge_base.clone(),
            "short-head".to_string(),
        ),
    ];

    for (base_commit, merge_base_commit, head_commit) in cases {
        let transport = FakeTransport::new();
        transport.enqueue(ok_body(
            &serde_json::json!({
                "status":"diverged",
                "ahead_by":2,
                "behind_by":1,
                "base_commit":{"sha":base_commit},
                "merge_base_commit":{"sha":merge_base_commit},
                "commits":[{"sha":head_commit}]
            })
            .to_string(),
        ));

        let error = client_with(transport)
            .compare_commits(
                &RepositoryIdentity::gwt_upstream(),
                "refs/tags/v9.66.0",
                "refs/heads/develop",
                &owner_deadline(),
            )
            .expect_err("resolved commit identities must be full OIDs");

        assert!(matches!(error, ApiError::Parse { .. }));
    }
}

#[test]
fn owner_comparison_rejects_mismatched_resolved_head_identity() {
    let base = "a".repeat(40);
    let requested_head = "c".repeat(40);
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(
        &serde_json::json!({
            "status":"ahead",
            "ahead_by":2,
            "behind_by":0,
            "base_commit":{"sha":base},
            "merge_base_commit":{"sha":base},
            "commits":[{"sha":"d".repeat(40)}]
        })
        .to_string(),
    ));

    let error = client_with(transport)
        .compare_commits(
            &RepositoryIdentity::gwt_upstream(),
            &base,
            &requested_head,
            &owner_deadline(),
        )
        .expect_err("resolved head must match the requested full commit SHA");

    assert!(matches!(error, ApiError::Parse { .. }));
}

#[test]
fn owner_comparison_rejects_missing_final_ahead_commit_identity() {
    let base = "a".repeat(40);
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(
        &serde_json::json!({
            "status":"ahead",
            "ahead_by":2,
            "behind_by":0,
            "base_commit":{"sha":base},
            "merge_base_commit":{"sha":base},
            "commits":[]
        })
        .to_string(),
    ));

    let error = client_with(transport)
        .compare_commits(
            &RepositoryIdentity::gwt_upstream(),
            &base,
            "refs/tags/v9.66.0",
            &owner_deadline(),
        )
        .expect_err("ahead comparison must resolve its final head commit");

    assert!(matches!(error, ApiError::Parse { .. }));
}

#[test]
fn owner_comparison_rejects_ahead_head_equal_to_base() {
    let base = "a".repeat(40);
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(
        &serde_json::json!({
            "status":"ahead",
            "ahead_by":1,
            "behind_by":0,
            "base_commit":{"sha":base},
            "merge_base_commit":{"sha":base},
            "commits":[{"sha":base}]
        })
        .to_string(),
    ));

    let error = client_with(transport)
        .compare_commits(
            &RepositoryIdentity::gwt_upstream(),
            &base,
            "refs/heads/develop",
            &owner_deadline(),
        )
        .expect_err("ahead comparison must resolve head beyond base");

    assert!(matches!(error, ApiError::Parse { .. }));
}

#[test]
fn owner_history_rejects_missing_merged_flag() {
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(
        r#"{"number":7,"merge_commit_sha":"abc123","merged_at":"2026-07-01T00:00:00Z"}"#,
    ));
    let error = client_with(transport)
        .fetch_merged_pull_request(
            &RepositoryIdentity::gwt_upstream(),
            IssueNumber(7),
            &owner_deadline(),
        )
        .expect_err("missing merged identity must fail closed");

    assert!(matches!(error, ApiError::Parse { .. }));
}

#[test]
fn owner_history_rejects_mismatched_pull_request_identity() {
    let pull_transport = FakeTransport::new();
    pull_transport.enqueue(ok_body(
        r#"{"number":8,"merged":true,"merge_commit_sha":"abc123","merged_at":"2026-07-01T00:00:00Z"}"#,
    ));
    let pull_error = client_with(pull_transport)
        .fetch_merged_pull_request(
            &RepositoryIdentity::gwt_upstream(),
            IssueNumber(7),
            &owner_deadline(),
        )
        .expect_err("mismatched pull request must fail closed");
    assert!(matches!(pull_error, ApiError::Parse { .. }));
}

#[test]
fn owner_history_validates_pull_request_identity_before_unmerged_outcome() {
    for body in [r#"{"merged":false}"#, r#"{"number":8,"merged":false}"#] {
        let transport = FakeTransport::new();
        transport.enqueue(ok_body(body));

        let error = client_with(transport)
            .fetch_merged_pull_request(
                &RepositoryIdentity::gwt_upstream(),
                IssueNumber(7),
                &owner_deadline(),
            )
            .expect_err("unmerged response must still identify the requested pull request");

        assert!(matches!(error, ApiError::Parse { .. }), "{body}");
    }
}

#[test]
fn owner_history_rejects_mismatched_release_identity() {
    let release_transport = FakeTransport::new();
    release_transport.enqueue(ok_body(
        r#"{"tag_name":"v9.65.0","target_commitish":"develop","published_at":"2026-07-02T00:00:00Z"}"#,
    ));
    let release_error = client_with(release_transport)
        .fetch_release_by_tag(
            &RepositoryIdentity::gwt_upstream(),
            "v9.66.0",
            &owner_deadline(),
        )
        .expect_err("mismatched release must fail closed");
    assert!(matches!(release_error, ApiError::Parse { .. }));
}

#[test]
fn owner_comparison_rejects_mismatched_resolved_base_identity() {
    let requested_base = "a".repeat(40);
    let resolved_base = "b".repeat(40);
    let resolved_head = "c".repeat(40);
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(
        &serde_json::json!({
            "status":"ahead",
            "ahead_by":2,
            "behind_by":0,
            "base_commit":{"sha":resolved_base},
            "merge_base_commit":{"sha":"b".repeat(40)},
            "commits":[{"sha":resolved_head}]
        })
        .to_string(),
    ));

    let error = client_with(transport)
        .compare_commits(
            &RepositoryIdentity::gwt_upstream(),
            &requested_base,
            &"c".repeat(40),
            &owner_deadline(),
        )
        .expect_err("resolved base must match the requested full commit SHA");

    assert!(matches!(error, ApiError::Parse { .. }));
}

#[test]
fn owner_comparison_rejects_malformed_forward_ancestry_shape() {
    let base = "a".repeat(40);
    let resolved_head = "c".repeat(40);
    let malformed = [
        ("ahead", 0, 0, base.clone()),
        ("ahead", 2, 1, base.clone()),
        ("ahead", 2, 0, "b".repeat(40)),
        ("identical", 1, 0, base.clone()),
    ];

    for (status, ahead_by, behind_by, merge_base) in malformed {
        let transport = FakeTransport::new();
        transport.enqueue(ok_body(
            &serde_json::json!({
                "status":status,
                "ahead_by":ahead_by,
                "behind_by":behind_by,
                "base_commit":{"sha":base},
                "merge_base_commit":{"sha":merge_base},
                "commits":[{"sha":resolved_head}]
            })
            .to_string(),
        ));
        let error = client_with(transport)
            .compare_commits(
                &RepositoryIdentity::gwt_upstream(),
                &base,
                "refs/heads/develop",
                &owner_deadline(),
            )
            .expect_err("malformed ancestry response must fail closed");
        assert!(matches!(error, ApiError::Parse { .. }));
    }
}

#[test]
fn owner_test_endpoint_override_requires_explicit_loopback_mode() {
    let rejected = client_with(FakeTransport::new()).with_test_endpoints(
        "http://127.0.0.1:43123",
        "http://127.0.0.1:43123/graphql",
        false,
    );
    assert!(matches!(
        rejected,
        Err(ApiError::TestOverrideRejected { .. })
    ));

    let remote = client_with(FakeTransport::new()).with_test_endpoints(
        "https://example.com",
        "https://example.com/graphql",
        true,
    );
    assert!(matches!(remote, Err(ApiError::TestOverrideRejected { .. })));

    let loopback = client_with(FakeTransport::new()).with_test_endpoints(
        "http://127.0.0.1:43123",
        "http://localhost:43123/graphql",
        true,
    );
    if cfg!(debug_assertions) {
        assert!(loopback.is_ok());
    } else {
        assert!(matches!(
            loopback,
            Err(ApiError::TestOverrideRejected { .. })
        ));
    }
}

#[test]
fn owner_environment_override_requires_complete_debug_loopback_contract() {
    let [mode, rest, graphql, token] = OWNER_ENV_KEYS;
    let _cleared = OWNER_ENV_KEYS.map(ScopedEnvOverride::unset);
    let _mode = ScopedEnvOverride::set(mode, "loopback-v1");

    let incomplete =
        HttpIssueClient::from_owner_environment_with_deadline("akiojin", "gwt", &owner_deadline());
    assert!(matches!(
        incomplete,
        Err(ApiError::TestOverrideRejected { .. })
    ));

    let _rest = ScopedEnvOverride::set(rest, "http://127.0.0.1:43123");
    let _graphql = ScopedEnvOverride::set(graphql, "http://localhost:43123/graphql");
    let _token = ScopedEnvOverride::set(token, "test-owner-token");
    let complete =
        HttpIssueClient::from_owner_environment_with_deadline("akiojin", "gwt", &owner_deadline());
    if cfg!(debug_assertions) {
        assert!(complete.is_ok());
    } else {
        assert!(matches!(
            complete,
            Err(ApiError::TestOverrideRejected { .. })
        ));
    }

    let _token = ScopedEnvOverride::set(token, " ");
    let empty_token =
        HttpIssueClient::from_owner_environment_with_deadline("akiojin", "gwt", &owner_deadline());
    assert!(matches!(
        empty_token,
        Err(ApiError::TestOverrideRejected { .. })
    ));
}

#[test]
fn owner_environment_override_rejects_an_expired_deadline_before_client_construction() {
    let [mode, rest, graphql, token] = OWNER_ENV_KEYS;
    let _mode = ScopedEnvOverride::set(mode, "loopback-v1");
    let _rest = ScopedEnvOverride::set(rest, "http://127.0.0.1:43123");
    let _graphql = ScopedEnvOverride::set(graphql, "http://localhost:43123/graphql");
    let _token = ScopedEnvOverride::set(token, "test-owner-token");
    let deadline = ResolutionDeadline::at(
        // test-hygiene: allow-wall-clock-deadline An already-expired instant exercises the real expiry comparison; nothing waits on it.
        Instant::now() - Duration::from_secs(1),
        Duration::from_secs(1),
    );

    let error =
        match HttpIssueClient::from_owner_environment_with_deadline("akiojin", "gwt", &deadline) {
            Err(error) => error,
            Ok(_) => panic!("expired override deadline must fail"),
        };

    assert!(matches!(error, ApiError::Timeout { .. }));
}

#[test]
fn issue_labels_use_directional_single_requests() {
    let transport = FakeTransport::new();
    transport.enqueue(HttpResponse {
        status: 200,
        headers: vec![],
        body: "[]".into(),
    });
    transport.enqueue(HttpResponse {
        status: 200,
        headers: vec![],
        body: "[]".into(),
    });
    let client = client_with(transport);
    client
        .add_labels_mutation(IssueNumber(42), &["new".into()])
        .unwrap();
    client
        .remove_label_mutation(IssueNumber(42), "category/review #1")
        .unwrap();
    let requests = client.transport().recorded();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, HttpMethod::Post);
    assert!(requests[0].url.ends_with("/issues/42/labels"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(requests[0].body.as_ref().unwrap()).unwrap(),
        serde_json::json!({"labels": ["new"]})
    );
    assert_eq!(requests[1].method, HttpMethod::Delete);
    assert!(requests[1]
        .url
        .ends_with("/issues/42/labels/category%2Freview%20%231"));
}

#[test]
fn issue_label_failure_certainty_does_not_retry() {
    for (status, unknown) in [(422, false), (503, true)] {
        for remove in [false, true] {
            let transport = FakeTransport::new();
            transport.enqueue(HttpResponse {
                status,
                headers: vec![],
                body: "{}".into(),
            });
            let client = client_with(transport);
            let error = if remove {
                client.remove_label_mutation(IssueNumber(42), "x")
            } else {
                client.add_labels_mutation(IssueNumber(42), &["x".into()])
            }
            .unwrap_err();
            assert_eq!(
                matches!(error, OwnerMutationError::RemoteOutcomeUnknown(_)),
                unknown
            );
            assert_eq!(client.transport().recorded().len(), 1);
        }
    }
}

#[test]
fn issue_labels_honor_and_settle_rest_budget() {
    for remove in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let ledger = gwt_core::github_budget::BudgetLedger::at(temp.path());
        let gate = Box::leak(Box::new(gwt_core::github_quota::QuotaGate::default()));
        let transport = FakeTransport::new();
        transport.enqueue(HttpResponse {
            status: 429,
            headers: vec![],
            body: String::new(),
        });
        let client = client_with(transport).with_budget(ledger.clone(), gate);
        let mutate = || {
            if remove {
                client.remove_label_mutation(IssueNumber(42), "x")
            } else {
                client.add_labels_mutation(IssueNumber(42), &["x".into()])
            }
        };
        assert!(matches!(
            mutate(),
            Err(OwnerMutationError::PreSubmit(ApiError::RateLimited { .. }))
        ));
        assert!(ledger
            .active_block(
                gwt_core::github_quota::GitHubQuota::Rest,
                SystemTime::now().into()
            )
            .is_some());
        assert!(matches!(
            mutate(),
            Err(OwnerMutationError::PreSubmit(ApiError::RateLimited { .. }))
        ));
        assert_eq!(client.transport().recorded().len(), 1);
        assert_eq!(
            ledger.snapshot(SystemTime::now().into()).local["core"].calls_last_hour,
            1
        );
    }
}

#[test]
fn workflow_reads_metadata_and_raw_yaml_at_the_specified_ref() {
    let transport = FakeTransport::new();
    let filename = "日本語 Release#?%.yml";
    let workflow_path = format!(".github/workflows/{filename}");
    let metadata = serde_json::json!({"path": workflow_path}).to_string();
    transport.enqueue(ok_body(&metadata));
    transport.enqueue(ok_body(&metadata));
    let yaml = "name: Release\non: workflow_dispatch\n";
    transport.enqueue(ok_body(yaml));
    transport.enqueue(HttpResponse {
        status: 204,
        headers: vec![],
        body: String::new(),
    });
    let client = client_with(transport);

    assert_eq!(client.workflow_path("1234").unwrap(), workflow_path);
    assert_eq!(client.workflow_path(filename).unwrap(), workflow_path);
    let git_ref = "feature/release &input=value#fragment";
    assert_eq!(client.workflow_definition(filename, git_ref).unwrap(), yaml);
    client
        .dispatch_workflow(filename, git_ref, &serde_json::Map::new())
        .unwrap();

    let requests = client.transport().recorded();
    assert_eq!(requests.len(), 4);
    assert_eq!(
        requests[0].url,
        "https://api.github.com/repos/octo/gwt/actions/workflows/1234"
    );
    let encoded_filename = "%E6%97%A5%E6%9C%AC%E8%AA%9E%20Release%23%3F%25.yml";
    assert_eq!(
        requests[1].url,
        format!("https://api.github.com/repos/octo/gwt/actions/workflows/{encoded_filename}")
    );
    assert_eq!(
        requests[2].url,
        format!("https://api.github.com/repos/octo/gwt/contents/.github/workflows/{encoded_filename}?ref=feature%2Frelease+%26input%3Dvalue%23fragment")
    );
    assert_eq!(
        requests[3].url,
        format!(
            "https://api.github.com/repos/octo/gwt/actions/workflows/{encoded_filename}/dispatches"
        )
    );
    assert_eq!(requests[3].method, HttpMethod::Post);
    let contents_url = reqwest::Url::parse(&requests[2].url).unwrap();
    assert_eq!(
        contents_url.path(),
        format!("/repos/octo/gwt/contents/.github/workflows/{encoded_filename}")
    );
    assert_eq!(
        contents_url.query_pairs().collect::<Vec<_>>(),
        vec![("ref".into(), git_ref.into())]
    );
    assert!(contents_url.fragment().is_none());
    for request in requests.iter().take(3) {
        assert_eq!(request.method, HttpMethod::Get);
        assert!(request.body.is_none());
        assert!(request
            .headers
            .contains(&("Authorization".into(), "Bearer test-token".into())));
        assert!(request
            .headers
            .contains(&("X-GitHub-Api-Version".into(), "2022-11-28".into())));
    }
    assert!(requests[0]
        .headers
        .contains(&("Accept".into(), "application/vnd.github+json".into())));
    assert!(requests[2]
        .headers
        .contains(&("Accept".into(), "application/vnd.github.raw+json".into())));
}

#[test]
fn workflow_dispatch_posts_inputs_and_accepts_no_content() {
    let transport = FakeTransport::new();
    transport.enqueue(HttpResponse {
        status: 204,
        headers: vec![],
        body: String::new(),
    });
    let client = client_with(transport);
    let inputs = serde_json::json!({"environment": "staging", "enabled": true})
        .as_object()
        .unwrap()
        .clone();

    client
        .dispatch_workflow("release.yml", "feature/release", &inputs)
        .unwrap();

    let requests = client.transport().recorded();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, HttpMethod::Post);
    assert_eq!(
        requests[0].url,
        "https://api.github.com/repos/octo/gwt/actions/workflows/release.yml/dispatches"
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(requests[0].body.as_deref().unwrap()).unwrap(),
        serde_json::json!({"ref": "feature/release", "inputs": inputs})
    );
    assert!(requests[0]
        .headers
        .contains(&("Authorization".into(), "Bearer test-token".into())));
    assert!(requests[0]
        .headers
        .contains(&("Content-Type".into(), "application/json".into())));
    assert!(requests[0]
        .headers
        .contains(&("X-GitHub-Api-Version".into(), "2022-11-28".into())));
}

#[test]
fn diagnostic_workflow_dispatch_returns_the_exact_run_with_a_dedicated_version() {
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(
        r#"{"workflow_run_id":42,"run_url":"https://api.github.com/repos/octo/gwt/actions/runs/42","html_url":"https://github.com/octo/gwt/actions/runs/42"}"#,
    ));
    let client = client_with(transport);
    let inputs = serde_json::json!({"request_id": "fixed-request"})
        .as_object()
        .unwrap()
        .clone();

    let ack = client
        .dispatch_diagnostic_workflow("develop", &inputs)
        .unwrap();

    assert_eq!(ack.workflow_run_id, 42);
    assert_eq!(
        ack.run_url,
        "https://api.github.com/repos/octo/gwt/actions/runs/42"
    );
    assert_eq!(ack.html_url, "https://github.com/octo/gwt/actions/runs/42");
    let requests = client.transport().recorded();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method, HttpMethod::Post);
    assert_eq!(
        request.url,
        "https://api.github.com/repos/octo/gwt/actions/workflows/windows-diagnostic.yml/dispatches"
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(request.body.as_deref().unwrap()).unwrap(),
        serde_json::json!({"ref": "develop", "inputs": inputs})
    );
    assert!(request
        .headers
        .contains(&("Authorization".into(), "Bearer test-token".into())));
    assert!(request
        .headers
        .contains(&("Content-Type".into(), "application/json".into())));
    assert_eq!(
        request
            .headers
            .iter()
            .filter(|(key, _)| key == "X-GitHub-Api-Version")
            .collect::<Vec<_>>(),
        vec![&("X-GitHub-Api-Version".into(), "2026-03-10".into())]
    );
}

#[test]
fn diagnostic_workflow_dispatch_rejects_unbound_or_malformed_acknowledgments_without_retry() {
    for (status, body) in [
        (200, "secret-input-value"),
        (
            200,
            r#"{"workflow_run_id":0,"run_url":"https://api.github.com/repos/octo/gwt/actions/runs/0","html_url":"https://github.com/octo/gwt/actions/runs/0"}"#,
        ),
        (
            200,
            r#"{"workflow_run_id":42,"run_url":"https://secret-input-value.invalid/repos/octo/gwt/actions/runs/42","html_url":"https://github.com/octo/gwt/actions/runs/42"}"#,
        ),
        (
            200,
            r#"{"workflow_run_id":42,"run_url":"https://api.github.com/repos/octo/gwt/actions/runs/42","html_url":"https://github.com/secret-input-value/gwt/actions/runs/42"}"#,
        ),
        (204, "secret-input-value"),
    ] {
        let transport = FakeTransport::new();
        transport.enqueue(HttpResponse {
            status,
            headers: vec![],
            body: body.into(),
        });
        let client = client_with(transport);
        let error = client
            .dispatch_diagnostic_workflow("develop", &serde_json::Map::new())
            .unwrap_err();
        assert!(matches!(error, ApiError::Unexpected(_)));
        assert!(!format!("{error:?} {error}").contains("secret-input-value"));
        assert_eq!(client.transport().recorded().len(), 1);
    }
}

#[test]
fn diagnostic_workflow_dispatch_refuses_empty_refs_before_submission() {
    let client = client_with(FakeTransport::new());
    assert!(client
        .dispatch_diagnostic_workflow("  ", &serde_json::Map::new())
        .is_err());
    assert!(client.transport().recorded().is_empty());
}

#[test]
fn diagnostic_workflow_context_hashes_fixed_assets_at_the_exact_default_head() {
    use sha2::{Digest, Sha256};
    let transport = FakeTransport::new();
    let commit = "a".repeat(40);
    for body in [
        serde_json::json!({"full_name":"octo/gwt","default_branch":"develop"}).to_string(),
        serde_json::json!({"object":{"type":"commit","sha":commit}}).to_string(),
        serde_json::json!({"id":7,"path":".github/workflows/windows-diagnostic.yml","state":"active"}).to_string(),
        "{\"fixed\":true}\n".into(),
        "fixed-patch\n".into(),
        "fixed-workflow\n".into(),
        "fixed-harness\n".into(),
    ] {
        transport.enqueue(ok_body(&body));
    }
    let client = client_with(transport);
    let context = client.diagnostic_workflow_context().unwrap();
    assert_eq!(
        context,
        serde_json::json!({
            "repository":"octo/gwt", "default_branch":"develop", "workflow_commit":commit,
            "workflow_id":7, "published":true,
            "profile_sha256":hex::encode(Sha256::digest(b"{\"fixed\":true}\n")),
            "patch_sha256":hex::encode(Sha256::digest(b"fixed-patch\n")),
            "workflow_sha256":hex::encode(Sha256::digest(b"fixed-workflow\n")),
            "harness_sha256":hex::encode(Sha256::digest(b"fixed-harness\n")),
        })
    );
    let requests = client.transport().recorded();
    assert_eq!(requests.len(), 7);
    for request in &requests {
        assert_eq!(request.method, HttpMethod::Get);
        assert!(request.body.is_none());
    }
    for (request, path) in requests[3..].iter().zip([
        ".github/diagnostics/windows/4777-restore-f351-v1/profile.json",
        ".github/diagnostics/windows/4777-restore-f351-v1/diagnostic.patch",
        ".github/workflows/windows-diagnostic.yml",
        ".github/diagnostics/windows/4777-restore-f351-v1/run.ps1",
    ]) {
        assert_eq!(
            request.url,
            format!("https://api.github.com/repos/octo/gwt/contents/{path}?ref={commit}")
        );
    }
}

fn diagnostic_run_metadata() -> serde_json::Value {
    serde_json::json!({"id":42,"repository":{"full_name":"octo/gwt"},"workflow_id":7,
        "path":".github/workflows/windows-diagnostic.yml","event":"workflow_dispatch",
        "head_sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","run_attempt":1,"status":"completed","conclusion":"success"})
}

fn diagnostic_artifacts() -> serde_json::Value {
    serde_json::json!({"total_count":1,"artifacts":[{"id":99,"name":"windows-diagnostic-result","size_in_bytes":4,
        "expired":false,"workflow_run":{"id":42}}]})
}

fn enqueue_diagnostic_run(transport: &FakeTransport, path: &str) -> serde_json::Value {
    let mut run = diagnostic_run_metadata();
    run["path"] = serde_json::json!(path);
    transport.enqueue(ok_body(&run.to_string()));
    enqueue_diagnostic_workflow(transport);
    transport.enqueue(ok_body(&diagnostic_artifacts().to_string()));
    enqueue_diagnostic_assets(transport);
    run
}

fn enqueue_diagnostic_workflow(transport: &FakeTransport) {
    transport.enqueue(ok_body(
        r#"{"id":7,"path":".github/workflows/windows-diagnostic.yml"}"#,
    ));
}

fn enqueue_diagnostic_assets(transport: &FakeTransport) {
    for body in [
        "fixed-profile",
        "fixed-patch",
        "fixed-workflow",
        "fixed-harness",
    ] {
        transport.enqueue(ok_body(body));
    }
}

#[test]
fn diagnostic_run_snapshot_hashes_assets_at_the_actual_run_head() {
    use sha2::{Digest, Sha256};
    for path in [
        ".github/workflows/windows-diagnostic.yml",
        ".github/workflows/windows-diagnostic.yml@refs/heads/develop",
        ".github/workflows/windows-diagnostic.yml@refs/heads/fix@canary",
    ] {
        let transport = FakeTransport::new();
        let run = enqueue_diagnostic_run(&transport, path);
        let client = client_with(transport);
        let snapshot = client.diagnostic_run_snapshot(42).unwrap();
        assert_eq!(snapshot["run"], run);
        for (key, body) in [
            ("profile_sha256", "fixed-profile"),
            ("patch_sha256", "fixed-patch"),
            ("workflow_sha256", "fixed-workflow"),
            ("harness_sha256", "fixed-harness"),
        ] {
            assert_eq!(snapshot[key], hex::encode(Sha256::digest(body.as_bytes())));
        }
        assert!(client.transport().recorded()[3..]
            .iter()
            .all(|request| request
                .url
                .ends_with("?ref=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")));
    }
}

#[test]
fn diagnostic_artifact_binds_a_fresh_run_and_drops_credentials_on_the_signed_download() {
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(&diagnostic_run_metadata().to_string()));
    enqueue_diagnostic_workflow(&transport);
    transport.enqueue(ok_body(&diagnostic_artifacts().to_string()));
    let signed = "https://productionresultssa19.blob.core.windows.net/actions-results/fixed.zip?sig=secret-input-value";
    transport.enqueue(HttpResponse {
        status: 302,
        headers: vec![("Location".into(), signed.into())],
        body: String::new(),
    });
    transport.enqueue_binary(BinaryHttpResponse {
        status: 200,
        headers: vec![],
        body: vec![0x50, 0x4b, 0xff, 0x00],
    });
    let client = client_with(transport);
    assert_eq!(
        client.diagnostic_artifact(42, 99).unwrap(),
        vec![0x50, 0x4b, 0xff, 0x00]
    );
    let requests = client.transport().recorded();
    assert_eq!(requests.len(), 5);
    assert_eq!(
        requests[3].url,
        "https://api.github.com/repos/octo/gwt/actions/artifacts/99/zip"
    );
    assert_eq!(requests[4].url, signed);
    assert!(requests[3]
        .headers
        .iter()
        .any(|(key, _)| key == "Authorization"));
    assert!(!requests[4]
        .headers
        .iter()
        .any(|(key, value)| key.eq_ignore_ascii_case("authorization")
            || value.contains("test-token")));
    assert!(requests
        .iter()
        .all(|request| request.method == HttpMethod::Get));
}

#[test]
fn diagnostic_run_snapshot_refuses_foreign_identity_and_incomplete_artifact_lists() {
    for case in ["repository", "workflow", "workflow_id", "artifacts"] {
        let transport = FakeTransport::new();
        let mut run = diagnostic_run_metadata();
        let mut artifacts = diagnostic_artifacts();
        if case == "repository" {
            run["repository"]["full_name"] = serde_json::json!("secret-input-value/foreign");
        } else if case == "workflow" {
            run["path"] = serde_json::json!(".github/workflows/foreign.yml@refs/heads/develop");
        } else if case == "workflow_id" {
            run["workflow_id"] = serde_json::json!(8);
            run["path"] = serde_json::json!(
                ".github/workflows/windows-diagnostic.yml@canary.yml@refs/heads/develop"
            );
        } else {
            artifacts["total_count"] = serde_json::json!(101);
        }
        transport.enqueue(ok_body(&run.to_string()));
        enqueue_diagnostic_workflow(&transport);
        transport.enqueue(ok_body(&artifacts.to_string()));
        enqueue_diagnostic_assets(&transport);
        let client = client_with(transport);
        let error = client.diagnostic_run_snapshot(42).unwrap_err();
        assert!(!format!("{error:?} {error}").contains("secret-input-value"));
        assert!(client.transport().recorded().len() <= 3);
    }
}

#[test]
fn diagnostic_artifact_refuses_untrusted_downloads_and_invalid_membership() {
    for case in ["host", "private", "redirect", "size", "foreign", "expired"] {
        let transport = FakeTransport::new();
        transport.enqueue(ok_body(&diagnostic_run_metadata().to_string()));
        enqueue_diagnostic_workflow(&transport);
        let mut artifacts = diagnostic_artifacts();
        if case == "size" {
            artifacts["artifacts"][0]["size_in_bytes"] = serde_json::json!(1024 * 1024 + 1);
        } else if case == "foreign" {
            artifacts["artifacts"][0]["workflow_run"]["id"] = serde_json::json!(43);
        } else if case == "expired" {
            artifacts["artifacts"][0]["expired"] = serde_json::json!(true);
        }
        transport.enqueue(ok_body(&artifacts.to_string()));
        let location = match case {
            "host" => "https://secret-input-value.invalid/fixed.zip",
            "private" => "https://127.0.0.1/secret-input-value.zip",
            _ => "https://productionresultssa19.blob.core.windows.net/actions-results/fixed.zip",
        };
        transport.enqueue(HttpResponse {
            status: 302,
            headers: vec![("Location".into(), location.into())],
            body: String::new(),
        });
        transport.enqueue(HttpResponse {
            status: 302,
            headers: vec![(
                "Location".into(),
                "https://secret-input-value.invalid/second".into(),
            )],
            body: String::new(),
        });
        let client = client_with(transport);
        let error = client.diagnostic_artifact(42, 99).unwrap_err();
        assert!(!format!("{error:?} {error}").contains("secret-input-value"));
        assert_eq!(
            client.transport().recorded().len(),
            match case {
                "foreign" => 3,
                "size" | "expired" => 3,
                "host" | "private" => 4,
                _ => 5,
            }
        );
    }
}

#[test]
fn reqwest_binary_transport_preserves_non_utf8_and_bounds_the_response() {
    use std::io::{Read, Write};
    for case in ["bytes", "declared", "stream"] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request).unwrap();
            let body = [0x50, 0x4b, 0xff, 0x00];
            let length = if case == "declared" {
                1024 * 1024 + 1
            } else {
                body.len()
            };
            if case == "stream" {
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
                    .unwrap();
                let _ = stream.write_all(&vec![0; 1024 * 1024 + 1]);
            } else {
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            }
            if case == "bytes" {
                stream.write_all(&body).unwrap();
            }
        });
        let response = ReqwestTransport::new().unwrap().execute_binary(
            HttpRequest {
                method: HttpMethod::Get,
                url: format!("http://{address}/fixed"),
                headers: vec![],
                body: None,
            },
            1024 * 1024,
        );
        if case != "bytes" {
            assert!(response.is_err());
        } else {
            assert_eq!(response.unwrap().body, vec![0x50, 0x4b, 0xff, 0x00]);
        }
        server.join().unwrap();
    }
}

#[test]
fn workflow_errors_do_not_expose_remote_response_bodies_or_inputs() {
    let transport = FakeTransport::new();
    for status in [403, 404, 422] {
        transport.enqueue(HttpResponse {
            status,
            headers: vec![],
            body: r#"{"message":"secret-input-value"}"#.into(),
        });
    }
    let client = client_with(transport);
    let inputs = serde_json::json!({"token": "secret-input-value"})
        .as_object()
        .unwrap()
        .clone();
    let errors = [
        client.workflow_path("1234").unwrap_err(),
        client
            .workflow_definition("release.yml", "main")
            .unwrap_err(),
        client
            .dispatch_workflow("release.yml", "main", &inputs)
            .unwrap_err(),
    ];
    assert!(matches!(errors[0], ApiError::PermissionDenied { .. }));
    for error in errors {
        assert!(!format!("{error:?} {error}").contains("secret-input-value"));
    }
    assert_eq!(
        client.transport().recorded().len(),
        3,
        "failures are not retried"
    );
}

#[test]
fn workflow_path_rejects_malformed_metadata_without_exposing_the_body() {
    let transport = FakeTransport::new();
    transport.enqueue(ok_body("secret-input-value"));
    transport.enqueue(ok_body(r#"{"message":"secret-input-value"}"#));
    let client = client_with(transport);
    for _ in 0..2 {
        let error = client.workflow_path("1234").unwrap_err();
        assert!(matches!(error, ApiError::Unexpected(_)));
        assert!(!format!("{error:?} {error}").contains("secret-input-value"));
    }
}

#[derive(Default)]
struct SecretWorkflowFailureTransport(std::sync::atomic::AtomicUsize);

impl HttpTransport for SecretWorkflowFailureTransport {
    fn execute(&self, _request: HttpRequest) -> Result<HttpResponse, HttpError> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(HttpError::Transport("secret-input-value".into()))
    }

    fn execute_with_deadline(
        &self,
        request: HttpRequest,
        _deadline: &ResolutionDeadline,
    ) -> Result<HttpResponse, HttpError> {
        self.execute(request)
    }
}

#[test]
fn workflow_errors_do_not_expose_transport_messages() {
    let client = HttpIssueClient::with_transport(
        SecretWorkflowFailureTransport::default(),
        "test-token".into(),
        "octo",
        "gwt",
    );
    let errors = [
        client.workflow_path("1234").unwrap_err(),
        client
            .workflow_definition("release.yml", "main")
            .unwrap_err(),
        client
            .dispatch_workflow("release.yml", "main", &serde_json::Map::new())
            .unwrap_err(),
    ];
    for error in errors {
        assert!(matches!(error, ApiError::Network(_)));
        assert!(!format!("{error:?} {error}").contains("secret-input-value"));
    }
}

#[test]
fn diagnostic_workflow_dispatch_sanitizes_transport_failure_without_retry() {
    let client = HttpIssueClient::with_transport(
        SecretWorkflowFailureTransport::default(),
        "test-token".into(),
        "octo",
        "gwt",
    );
    let error = client
        .dispatch_diagnostic_workflow("develop", &serde_json::Map::new())
        .unwrap_err();
    assert!(matches!(error, ApiError::Network(_)));
    assert!(!format!("{error:?} {error}").contains("secret-input-value"));
    assert_eq!(
        client
            .transport()
            .0
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
}

#[test]
fn workflow_requests_honor_and_settle_the_shared_rest_budget() {
    let temp = tempfile::tempdir().unwrap();
    let ledger = gwt_core::github_budget::BudgetLedger::at(temp.path());
    let gate = Box::leak(Box::new(gwt_core::github_quota::QuotaGate::default()));
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(r#"{"path":".github/workflows/release.yml"}"#));
    transport.enqueue(ok_body("on: workflow_dispatch\n"));
    transport.enqueue(HttpResponse {
        status: 429,
        headers: vec![("Retry-After".into(), "60".into())],
        body: "secret-input-value".into(),
    });
    let client = client_with(transport).with_budget(ledger.clone(), gate);
    client.workflow_path("1234").unwrap();
    client.workflow_definition("release.yml", "main").unwrap();
    assert!(matches!(
        client.dispatch_workflow("release.yml", "main", &serde_json::Map::new()),
        Err(ApiError::RateLimited {
            retry_after: Some(60)
        })
    ));
    assert!(ledger
        .active_block(
            gwt_core::github_quota::GitHubQuota::Rest,
            SystemTime::now().into()
        )
        .is_some());
    assert!(matches!(
        client.workflow_path("1234"),
        Err(ApiError::RateLimited { .. })
    ));
    assert!(matches!(
        client.workflow_definition("release.yml", "main"),
        Err(ApiError::RateLimited { .. })
    ));
    assert!(matches!(
        client.dispatch_workflow("release.yml", "main", &serde_json::Map::new()),
        Err(ApiError::RateLimited { .. })
    ));
    assert_eq!(client.transport().recorded().len(), 3);
    assert_eq!(
        ledger.snapshot(SystemTime::now().into()).local["core"].calls_last_hour,
        3
    );
}

fn discussion_categories_page(
    nodes: serde_json::Value,
    next: bool,
    cursor: Option<&str>,
) -> HttpResponse {
    ok_body(
        &serde_json::json!({"data":{"repository":{
            "id":"R_gwt", "discussionCategories":{
                "nodes":nodes, "pageInfo":{"hasNextPage":next,"endCursor":cursor}
            }
        }}})
        .to_string(),
    )
}

#[test]
fn pm_create_discussion_resolves_repository_categories_before_mutating() {
    for category in ["Announcements", "DIC_announcements"] {
        let transport = FakeTransport::new();
        transport.enqueue(discussion_categories_page(
            serde_json::json!([{"id":"DIC_general","name":"General"}]),
            true,
            Some("next"),
        ));
        transport.enqueue(discussion_categories_page(
            serde_json::json!([{"id":"DIC_announcements","name":"Announcements"}]),
            false,
            None,
        ));
        transport.enqueue(ok_body(
            r#"{"data":{"createDiscussion":{"discussion":{
            "id":"D_1","number":42,"url":"https://github.com/octo/gwt/discussions/42"
        }}}}"#,
        ));
        let client = client_with(transport);
        let discussion = client
            .create_github_discussion(category, "Title", "Body")
            .unwrap();
        assert_eq!(discussion.id, "D_1");
        assert_eq!(discussion.number, 42);
        assert_eq!(discussion.url, "https://github.com/octo/gwt/discussions/42");
        let requests = client.transport().recorded();
        assert_eq!(requests.len(), 3);
        assert!(requests
            .iter()
            .all(|request| request.method == HttpMethod::Post
                && request.url == "https://api.github.com/graphql"
                && request
                    .headers
                    .contains(&("Authorization".into(), "Bearer test-token".into()))));
        let second: serde_json::Value =
            serde_json::from_str(requests[1].body.as_deref().unwrap()).unwrap();
        assert_eq!(second["variables"]["after"], "next");
        assert_eq!(second["variables"]["owner"], "octo");
        assert_eq!(second["variables"]["repo"], "gwt");
        let mutation: serde_json::Value =
            serde_json::from_str(requests[2].body.as_deref().unwrap()).unwrap();
        assert!(mutation["query"]
            .as_str()
            .unwrap()
            .contains("createDiscussion"));
        assert_eq!(
            mutation["variables"],
            serde_json::json!({
                "repositoryId":"R_gwt", "categoryId":"DIC_announcements", "title":"Title", "body":"Body"
            })
        );
    }
}

#[test]
fn pm_create_discussion_refuses_foreign_categories_and_incomplete_pagination() {
    for (category, next) in [("DIC_foreign", false), ("General", true)] {
        let transport = FakeTransport::new();
        transport.enqueue(discussion_categories_page(
            serde_json::json!([{"id":"DIC_general","name":"General"}]),
            next,
            None,
        ));
        let client = client_with(transport);
        assert!(client
            .create_github_discussion(category, "Title", "Body")
            .is_err());
        assert_eq!(
            client.transport().recorded().len(),
            1,
            "refusal must precede mutation"
        );
    }
}

#[test]
fn pm_create_discussion_rejects_invalid_created_identity() {
    for discussion in [
        serde_json::json!({"id":"D_1","number":0,"url":"https://github.com/octo/gwt/discussions/0"}),
        serde_json::json!({"id":"D_1","number":42,"url":"https://github.com/octo/foreign/discussions/42"}),
    ] {
        let transport = FakeTransport::new();
        transport.enqueue(discussion_categories_page(
            serde_json::json!([{"id":"DIC_general","name":"General"}]),
            false,
            None,
        ));
        transport.enqueue(ok_body(
            &serde_json::json!({"data":{"createDiscussion":{"discussion":discussion}}}).to_string(),
        ));
        let client = client_with(transport);
        assert!(matches!(
            client.create_github_discussion("General", "Title", "Body"),
            Err(ApiError::Parse { .. })
        ));
        assert_eq!(
            client.transport().recorded().len(),
            2,
            "mutation must not be retried"
        );
    }
}

#[test]
fn pm_required_status_checks_use_only_the_dedicated_endpoint_and_preserve_app_ids() {
    let transport = FakeTransport::new();
    let settings = serde_json::json!({"strict":false,"checks":[{"context":"CI","app_id":1234}]});
    transport.enqueue(ok_body(&settings.to_string()));
    transport.enqueue(ok_body(&settings.to_string()));
    let client = client_with(transport);
    assert_eq!(client.required_status_checks("develop").unwrap(), settings);
    assert_eq!(
        client
            .update_required_status_checks("develop", &settings)
            .unwrap(),
        settings
    );
    let requests = client.transport().recorded();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_eq!(request.url, "https://api.github.com/repos/octo/gwt/branches/develop/protection/required_status_checks");
        assert!(request
            .headers
            .contains(&("Authorization".into(), "Bearer test-token".into())));
    }
    assert_eq!(requests[0].method, HttpMethod::Get);
    assert_eq!(requests[0].body, None);
    assert_eq!(requests[1].method, HttpMethod::Patch);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(requests[1].body.as_deref().unwrap()).unwrap(),
        settings
    );
}

#[test]
fn pm_required_status_checks_refuse_out_of_scope_branches_and_fields_before_transport() {
    let client = client_with(FakeTransport::new());
    for branch in ["feature/topic", "develop/protection", "refs/heads/main"] {
        assert!(client.required_status_checks(branch).is_err());
        assert!(client
            .update_required_status_checks(branch, &serde_json::json!({"strict":true}))
            .is_err());
    }
    for settings in [
        serde_json::json!({"strict":true,"contexts":["CI"]}),
        serde_json::json!({"strict":true,"enforce_admins":false}),
        serde_json::json!({"checks":[{"context":"CI","app_id":"1234"}]}),
        serde_json::json!({"checks":[{"context":"CI","other":true}]}),
        serde_json::json!({"strict":"true"}),
    ] {
        assert!(client
            .update_required_status_checks("main", &settings)
            .is_err());
    }
    assert!(client.transport().recorded().is_empty());
}

#[test]
fn pm_settings_and_discussion_requests_honor_shared_budget_refusals() {
    let temp = tempfile::tempdir().unwrap();
    let ledger = gwt_core::github_budget::BudgetLedger::at(temp.path());
    let gate = Box::leak(Box::new(gwt_core::github_quota::QuotaGate::default()));
    let transport = FakeTransport::new();
    transport.enqueue(HttpResponse {
        status: 429,
        headers: vec![],
        body: String::new(),
    });
    transport.enqueue(ok_body(
        r#"{"errors":[{"type":"RATE_LIMITED","message":"limited"}]}"#,
    ));
    let client = client_with(transport).with_budget(ledger.clone(), gate);
    assert!(matches!(
        client.required_status_checks("main"),
        Err(ApiError::RateLimited { .. })
    ));
    assert!(matches!(
        client.update_required_status_checks("main", &serde_json::json!({"strict":true})),
        Err(ApiError::RateLimited { .. })
    ));
    assert!(matches!(
        client.pm_settings_snapshot(
            "repository.settings.set",
            &serde_json::json!({"description":"New"})
        ),
        Err(ApiError::RateLimited { .. })
    ));
    assert!(matches!(
        client.create_github_discussion("General", "Title", "Body"),
        Err(ApiError::RateLimited { .. })
    ));
    assert!(matches!(
        client.create_github_discussion("General", "Title", "Body"),
        Err(ApiError::RateLimited { .. })
    ));
    assert_eq!(client.transport().recorded().len(), 2);
    let snapshot = ledger.snapshot(SystemTime::now().into());
    assert_eq!(snapshot.local["core"].calls_last_hour, 1);
    assert_eq!(snapshot.local["graphql"].calls_last_hour, 1);
}

#[test]
fn pm_bounded_settings_use_fixed_endpoints_and_verify_requested_changes() {
    use serde_json::json;
    for (operation, params, before, after, path, patch) in [
        (
            "pr.reopen",
            json!({"number":7}),
            json!({"number":7,"state":"closed","merged":false,"base":{"repo":{"full_name":"octo/gwt"}}}),
            json!({"number":7,"state":"open","merged":false,"base":{"repo":{"full_name":"octo/gwt"}}}),
            "/repos/octo/gwt/pulls/7",
            json!({"state":"open"}),
        ),
        (
            "release.metadata.set",
            json!({"tag":"v1/rc","name":"New","body":"","prerelease":true}),
            json!({"id":17,"url":"https://api.github.com/repos/octo/gwt/releases/17","tag_name":"v1/rc","target_commitish":"main","draft":false,"name":"Old","body":"Old notes","prerelease":false}),
            json!({"id":17,"url":"https://api.github.com/repos/octo/gwt/releases/17","tag_name":"v1/rc","target_commitish":"main","draft":false,"name":"New","body":"","prerelease":true}),
            "/repos/octo/gwt/releases/tags/v1%2Frc",
            json!({"name":"New","body":"","prerelease":true}),
        ),
        (
            "repository.settings.set",
            json!({"description":"New","allow_auto_merge":true}),
            json!({"id":42,"full_name":"octo/gwt","description":"Old","allow_auto_merge":false}),
            json!({"id":42,"full_name":"octo/gwt","description":"New","allow_auto_merge":true}),
            "/repos/octo/gwt",
            json!({"description":"New","allow_auto_merge":true}),
        ),
    ] {
        let transport = FakeTransport::new();
        transport.enqueue(ok_body(&before.to_string()));
        transport.enqueue(ok_body(&after.to_string()));
        let client = client_with(transport);
        let snapshot = client.pm_settings_snapshot(operation, &params).unwrap();
        let result = client
            .pm_settings_mutate(operation, &params, &snapshot)
            .unwrap();
        assert!(result.is_object());
        let requests = client.transport().recorded();
        assert_eq!(requests[0].method, HttpMethod::Get);
        assert_eq!(requests[0].url, format!("https://api.github.com{path}"));
        assert_eq!(requests[1].method, HttpMethod::Patch);
        let mutation_path = if operation == "release.metadata.set" {
            "/repos/octo/gwt/releases/17"
        } else {
            path
        };
        assert_eq!(
            requests[1].url,
            format!("https://api.github.com{mutation_path}")
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(requests[1].body.as_ref().unwrap()).unwrap(),
            patch
        );
        assert!(requests.iter().all(|request| request
            .headers
            .iter()
            .any(|(name, value)| name == "Authorization" && value == "Bearer test-token")));
    }
}

#[test]
fn pm_bounded_settings_reject_unscoped_fields_and_wrong_types_before_transport() {
    use gwt_github::client::http::validate_pm_settings;
    use serde_json::json;
    for (operation, params) in [
        ("raw.patch", json!({"url":"/repos/other/repo"})),
        ("pr.reopen", json!({"number":0})),
        ("pr.reopen", json!({"number":7,"repo":"other/repo"})),
        ("release.metadata.set", json!({"tag":"v1","draft":false})),
        (
            "release.metadata.set",
            json!({"tag":"v1","target_commitish":"main"}),
        ),
        ("repository.settings.set", json!({"visibility":"public"})),
        ("repository.settings.set", json!({"name":"renamed"})),
        ("repository.settings.set", json!({"allow_auto_merge":"yes"})),
        (
            "repository.settings.set",
            json!({"merge_commit_title":"unknown"}),
        ),
        (
            "repository.settings.set",
            json!({"topics":["rust"],"description":"mixed"}),
        ),
        (
            "repository.settings.set",
            json!({"security_and_analysis":{"secret_scanning":{"status":"unknown"}}}),
        ),
        (
            "repository.settings.set",
            json!({"security_and_analysis":{"unknown":{"status":"enabled"}}}),
        ),
    ] {
        assert!(
            validate_pm_settings(operation, &params).is_err(),
            "{operation}: {params}"
        );
        let client = client_with(FakeTransport::new());
        assert!(client.pm_settings_snapshot(operation, &params).is_err());
        assert!(client.transport().recorded().is_empty());
    }
}

/// The PM asked for this change, so a refusal says what GitHub said.
#[test]
fn pm_settings_read_failures_keep_the_reason_github_gave() {
    for (status, body, expected) in [
        (404, r#"{"message":"Not Found"}"#, "not found"),
        (
            403,
            r#"{"message":"Resource not accessible by integration"}"#,
            "not accessible by integration",
        ),
    ] {
        let transport = FakeTransport::new();
        transport.enqueue(HttpResponse {
            status,
            headers: Vec::new(),
            body: body.into(),
        });
        let error = client_with(transport)
            .pm_settings_snapshot("pr.reopen", &serde_json::json!({"number":7}))
            .unwrap_err()
            .to_string();
        assert!(error.to_lowercase().contains(expected), "{error}");
    }
}

#[test]
fn pm_bounded_settings_refuse_foreign_snapshots_and_unconfirmed_mutations() {
    use serde_json::json;
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(
        r#"{"id":42,"full_name":"other/repo","description":"Old"}"#,
    ));
    let client = client_with(transport);
    let params = json!({"description":"New"});
    assert!(client
        .pm_settings_snapshot("repository.settings.set", &params)
        .is_err());
    assert!(client
        .pm_settings_mutate(
            "repository.settings.set",
            &params,
            &json!({"id":42,"full_name":"other/repo","description":"Old"})
        )
        .is_err());
    assert_eq!(client.transport().recorded().len(), 1);

    let transport = FakeTransport::new();
    transport.enqueue(ok_body(
        r#"{"id":42,"full_name":"octo/gwt","description":"Old"}"#,
    ));
    transport.enqueue(ok_body(
        r#"{"id":42,"full_name":"octo/gwt","description":"Still old"}"#,
    ));
    let client = client_with(transport);
    let before = client
        .pm_settings_snapshot("repository.settings.set", &params)
        .unwrap();
    assert!(client
        .pm_settings_mutate("repository.settings.set", &params, &before)
        .is_err());

    let client = client_with(FakeTransport::new());
    assert!(client.pm_settings_mutate("pr.reopen", &json!({"number":7}), &json!({"number":7,"state":"closed","merged":true,"base":{"repo":{"full_name":"octo/gwt"}}})).is_err());
    assert!(client.transport().recorded().is_empty());
}

/// Issue #7311 (feedback #5975): the PM had no canonical operation to clear a
/// branch protection deficiency that Issues flagged. The typed
/// `repository.branch_protection.update` rewrites only the requested fields
/// and carries every other protection field through the full-replacement PUT.
#[test]
fn pm_branch_protection_update_preserves_unrequested_fields_and_confirms_effect() {
    use gwt_github::client::http::validate_pm_settings;
    use serde_json::json;
    let params = json!({
        "branch":"develop",
        "allow_force_pushes":false,
        "required_conversation_resolution":true,
        "strict":true
    });
    validate_pm_settings("repository.branch_protection.update", &params).unwrap();
    let current = json!({
        "url":"https://api.github.com/repos/octo/gwt/branches/develop/protection",
        "required_status_checks":{"strict":false,"contexts":["Rust","Build"],
            "checks":[{"context":"Rust","app_id":15368},{"context":"Build","app_id":null}]},
        "enforce_admins":{"enabled":false},
        "required_pull_request_reviews":{"dismiss_stale_reviews":true,
            "require_code_owner_reviews":false,"required_approving_review_count":1,
            "require_last_push_approval":false},
        "required_linear_history":{"enabled":true},
        "allow_force_pushes":{"enabled":true},
        "allow_deletions":{"enabled":false},
        "block_creations":{"enabled":false},
        "required_conversation_resolution":{"enabled":false},
        "lock_branch":{"enabled":false},
        "allow_fork_syncing":{"enabled":false},
        "required_signatures":{"enabled":false}
    });
    let mut updated = current.clone();
    updated["allow_force_pushes"]["enabled"] = false.into();
    updated["required_conversation_resolution"]["enabled"] = true.into();
    updated["required_status_checks"]["strict"] = true.into();
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(&current.to_string()));
    transport.enqueue(ok_body(&updated.to_string()));
    let client = client_with(transport);
    let before = client
        .pm_settings_snapshot("repository.branch_protection.update", &params)
        .unwrap();
    assert_eq!(before["repository"], "octo/gwt");
    assert_eq!(before["branch"], "develop");
    assert_eq!(before["allow_force_pushes"], true);
    let after = client
        .pm_settings_mutate("repository.branch_protection.update", &params, &before)
        .unwrap();
    assert_eq!(after["allow_force_pushes"], false);
    assert_eq!(after["required_conversation_resolution"], true);
    let requests = client.transport().recorded();
    assert_eq!(
        requests[0].url,
        "https://api.github.com/repos/octo/gwt/branches/develop/protection"
    );
    assert_eq!(requests[1].method.as_str(), "PUT");
    assert_eq!(requests[1].url, requests[0].url);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(requests[1].body.as_ref().unwrap()).unwrap(),
        json!({
            "required_status_checks":{"strict":true,
                "checks":[{"context":"Build","app_id":-1},{"context":"Rust","app_id":15368}]},
            "enforce_admins":false,
            "required_pull_request_reviews":{"dismiss_stale_reviews":true,
                "require_code_owner_reviews":false,"required_approving_review_count":1,
                "require_last_push_approval":false},
            "restrictions":null,
            "required_linear_history":true,
            "allow_force_pushes":false,
            "allow_deletions":false,
            "block_creations":false,
            "required_conversation_resolution":true,
            "lock_branch":false,
            "allow_fork_syncing":false
        })
    );

    // A response that silently dropped an unrequested field is not confirmed.
    let mut drifted = updated.clone();
    drifted["required_linear_history"]["enabled"] = false.into();
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(&current.to_string()));
    transport.enqueue(ok_body(&drifted.to_string()));
    let client = client_with(transport);
    let before = client
        .pm_settings_snapshot("repository.branch_protection.update", &params)
        .unwrap();
    assert!(client
        .pm_settings_mutate("repository.branch_protection.update", &params, &before)
        .is_err());

    // `strict` needs existing required status checks; refuse before the PUT.
    let mut no_checks = current.clone();
    no_checks
        .as_object_mut()
        .unwrap()
        .remove("required_status_checks");
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(&no_checks.to_string()));
    let client = client_with(transport);
    let before = client
        .pm_settings_snapshot("repository.branch_protection.update", &params)
        .unwrap();
    assert!(client
        .pm_settings_mutate("repository.branch_protection.update", &params, &before)
        .is_err());
    assert_eq!(client.transport().recorded().len(), 1);

    for params in [
        json!({"branch":"feature","allow_force_pushes":false}),
        json!({"branch":"develop"}),
        json!({"branch":"develop","allow_deletions":true}),
        json!({"branch":"develop","enforce_admins":"yes"}),
        json!({"allow_force_pushes":false}),
    ] {
        assert!(
            validate_pm_settings("repository.branch_protection.update", &params).is_err(),
            "{params}"
        );
    }
}

#[test]
fn pm_bounded_topics_and_security_use_only_their_typed_fields() {
    use serde_json::json;
    let transport = FakeTransport::new();
    transport.enqueue(ok_body(r#"{"names":["rust"]}"#));
    transport.enqueue(ok_body(r#"{"names":["gwt","rust"]}"#));
    let client = client_with(transport);
    let params = json!({"topics":["rust","gwt"]});
    let before = client
        .pm_settings_snapshot("repository.settings.set", &params)
        .unwrap();
    client
        .pm_settings_mutate("repository.settings.set", &params, &before)
        .unwrap();
    let requests = client.transport().recorded();
    assert_eq!(
        requests[0].url,
        "https://api.github.com/repos/octo/gwt/topics"
    );
    assert_eq!(requests[1].method.as_str(), "PUT");
    assert_eq!(requests[1].url, requests[0].url);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(requests[1].body.as_ref().unwrap()).unwrap(),
        json!({"names":["rust","gwt"]})
    );

    let transport = FakeTransport::new();
    transport.enqueue(ok_body(r#"{"id":42,"full_name":"octo/gwt","security_and_analysis":{"secret_scanning":{"status":"disabled"}}}"#));
    transport.enqueue(ok_body(r#"{"id":42,"full_name":"octo/gwt","security_and_analysis":{"secret_scanning":{"status":"enabled"},"unrelated":{"status":"enabled"}}}"#));
    let client = client_with(transport);
    let params = json!({"security_and_analysis":{"secret_scanning":{"status":"enabled"}}});
    let before = client
        .pm_settings_snapshot("repository.settings.set", &params)
        .unwrap();
    let after = client
        .pm_settings_mutate("repository.settings.set", &params, &before)
        .unwrap();
    assert!(after["security_and_analysis"].get("unrelated").is_none());
    assert_eq!(client.transport().recorded()[1].method, HttpMethod::Patch);
}

#[test]
fn pm_bounded_pr_review_submits_only_explicit_events_and_checks_actual_state() {
    use gwt_github::client::http::validate_pm_settings;
    use serde_json::json;
    for (event, state) in [
        ("COMMENT", "COMMENTED"),
        ("APPROVE", "APPROVED"),
        ("REQUEST_CHANGES", "CHANGES_REQUESTED"),
    ] {
        let transport = FakeTransport::new();
        transport.enqueue(ok_body(r#"{"number":7,"state":"open","merged":false,"base":{"repo":{"full_name":"octo/gwt"}}}"#));
        transport.enqueue(created(&json!({"id":19,"pull_request_url":"https://api.github.com/repos/octo/gwt/pulls/7","state":state,"body":"Review"}).to_string()));
        let client = client_with(transport);
        let params = json!({"number":7,"event":event,"body":"Review"});
        let before = client
            .pm_settings_snapshot("pr.review.submit", &params)
            .unwrap();
        let after = client
            .pm_settings_mutate("pr.review.submit", &params, &before)
            .unwrap();
        assert_eq!(after["state"], state);
        let requests = client.transport().recorded();
        assert_eq!(requests[1].method, HttpMethod::Post);
        assert_eq!(
            requests[1].url,
            "https://api.github.com/repos/octo/gwt/pulls/7/reviews"
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(requests[1].body.as_ref().unwrap()).unwrap(),
            json!({"event":event,"body":"Review"})
        );
    }
    for params in [
        json!({"number":7,"event":"PENDING"}),
        json!({"number":7,"event":"COMMENT"}),
        json!({"number":7,"event":"REQUEST_CHANGES","body":" "}),
        json!({"number":7,"event":"APPROVE","repo":"other/repo"}),
    ] {
        assert!(validate_pm_settings("pr.review.submit", &params).is_err());
    }
    assert!(
        validate_pm_settings("pr.review.submit", &json!({"number":7,"event":"APPROVE"})).is_ok()
    );
    let before = json!({"repository":"octo/gwt","number":7,"state":"open","merged":false});
    let params = json!({"number":7,"event":"APPROVE"});
    let transport = FakeTransport::new();
    transport.enqueue(created(r#"{"id":19,"pull_request_url":"https://api.github.com/repos/octo/gwt/pulls/7","state":"PENDING","body":""}"#));
    assert!(client_with(transport)
        .pm_settings_mutate("pr.review.submit", &params, &before)
        .is_err());
    let transport = FakeTransport::new();
    transport.enqueue(HttpResponse {
        status: 403,
        headers: vec![],
        body: r#"{"message":"Can not approve your own pull request"}"#.into(),
    });
    assert!(matches!(
        client_with(transport).pm_settings_mutate("pr.review.submit", &params, &before),
        Err(ApiError::PermissionDenied { .. })
    ));
}

/// github-identity-separation AC-011: the refusal comes before any request.
#[test]
fn gwts_app_never_approves_a_pull_request() {
    use gwt_core::github_identity::{with_identity, GitHubCall, GitHubCredential, GitHubIdentity};
    struct App;
    impl GitHubIdentity for App {
        fn account(&self) -> Option<String> {
            Some("app-77".into())
        }
        fn credential(&self, _: &GitHubCall) -> Result<Option<GitHubCredential>, String> {
            Ok(None)
        }
    }
    let before =
        serde_json::json!({"repository":"octo/gwt","number":7,"state":"open","merged":false});
    let submit = |params: serde_json::Value, answer: Option<&str>| {
        let transport = FakeTransport::new();
        if let Some(body) = answer {
            transport.enqueue(created(body));
        }
        with_identity(std::sync::Arc::new(App), || {
            client_with(transport).pm_settings_mutate("pr.review.submit", &params, &before)
        })
    };
    let refusal = submit(serde_json::json!({"number":7,"event":"APPROVE"}), None).unwrap_err();
    assert!(
        refusal.to_string().contains("does not approve"),
        "{refusal}"
    );
    submit(
        serde_json::json!({"number":7,"event":"REQUEST_CHANGES","body":"no"}),
        Some(r#"{"id":19,"pull_request_url":"https://api.github.com/repos/octo/gwt/pulls/7","state":"CHANGES_REQUESTED","body":"no"}"#),
    )
    .unwrap();

    // A client that started with the App keeps its token when the project goes
    // back to the person's login meanwhile.
    let kept = HttpIssueClient::with_transport(
        FakeTransport::new(),
        "ghs_dummy".to_string(),
        "octo",
        "gwt",
    );
    let refusal = kept
        .pm_settings_mutate(
            "pr.review.submit",
            &serde_json::json!({"number":7,"event":"APPROVE"}),
            &before,
        )
        .unwrap_err();
    assert!(
        refusal.to_string().contains("does not approve"),
        "{refusal}"
    );
}

// ---------------------------------------------------------------------------
// Issue #7643: themes (Issues that have sub-issues)
// ---------------------------------------------------------------------------

fn graphql_ok(data: serde_json::Value) -> HttpResponse {
    HttpResponse {
        status: 200,
        headers: Vec::new(),
        body: serde_json::json!({ "data": data }).to_string(),
    }
}

fn theme_page(nodes: serde_json::Value, next: Option<&str>) -> HttpResponse {
    graphql_ok(serde_json::json!({
        "repository": { "issues": {
            "nodes": nodes,
            "pageInfo": { "hasNextPage": next.is_some(), "endCursor": next },
        }}
    }))
}

#[test]
fn list_themes_returns_only_issues_with_sub_issues_across_pages() {
    let transport = FakeTransport::new();
    transport.enqueue(theme_page(
        serde_json::json!([
            { "number": 5, "title": "Plain", "body": "", "url": "https://github.com/o/r/issues/5",
              "subIssuesSummary": { "total": 0, "completed": 0 }, "subIssues": { "nodes": [] } },
            { "number": 7, "title": "Full refresh", "body": "Rebuild every screen.",
              "url": "https://github.com/o/r/issues/7",
              "subIssuesSummary": { "total": 3, "completed": 1 },
              "subIssues": { "nodes": [
                { "number": 8, "title": "Status bar", "state": "OPEN",
                  "url": "https://github.com/o/r/issues/8", "repository": { "nameWithOwner": "o/r" } },
                { "number": 9, "title": "Home", "state": "CLOSED", "stateReason": "NOT_PLANNED",
                  "url": "https://github.com/o/r/issues/9", "repository": { "nameWithOwner": "O/R" } },
                { "number": 3, "title": "Elsewhere", "state": "OPEN",
                  "url": "https://github.com/o/other/issues/3", "repository": { "nameWithOwner": "o/other" } }
              ] } }
        ]),
        Some("cursor-1"),
    ));
    transport.enqueue(theme_page(
        serde_json::json!([
            { "number": 20, "title": "Second page", "body": "", "url": "https://github.com/o/r/issues/20",
              "subIssuesSummary": { "total": 1, "completed": 1 },
              "subIssues": { "nodes": [
                { "number": 21, "title": "Done", "state": "CLOSED",
                  "url": "https://github.com/o/r/issues/21", "repository": { "nameWithOwner": "o/r" } }
              ] } }
        ]),
        None,
    ));
    let client = HttpIssueClient::with_transport(transport, "token".into(), "o", "r");

    let listing = client.list_themes().expect("themes");

    assert!(!listing.truncated);
    let numbers: Vec<u64> = listing.themes.iter().map(|theme| theme.number.0).collect();
    assert_eq!(numbers, vec![7, 20]);
    let theme = &listing.themes[0];
    assert_eq!(theme.title, "Full refresh");
    assert_eq!(theme.body, "Rebuild every screen.");
    assert_eq!(theme.url, "https://github.com/o/r/issues/7");
    assert_eq!((theme.sub_issues_total, theme.sub_issues_completed), (3, 1));
    assert_eq!(theme.sub_issues.len(), 3);
    assert_eq!(theme.sub_issues[0].state, IssueState::Open);
    assert_eq!(theme.sub_issues[1].state, IssueState::Closed);
    assert!(
        theme.sub_issues[1].in_repository,
        "the repository name is case-insensitive"
    );
    assert!(!theme.sub_issues[2].in_repository);
    let given_up: Vec<_> = theme
        .sub_issues
        .iter()
        .map(|issue| issue.cancelled)
        .collect();
    assert_eq!(given_up, [false, true, false]);

    let requests = client.transport().recorded();
    assert_eq!(requests.len(), 2);
    let second: serde_json::Value =
        serde_json::from_str(requests[1].body.as_deref().unwrap()).unwrap();
    assert_eq!(second["variables"]["after"], "cursor-1");
    assert!(second["query"].as_str().unwrap().contains("states:OPEN"));
}

#[test]
fn list_themes_stops_at_the_page_limit_and_says_so() {
    let transport = FakeTransport::new();
    for _ in 0..40 {
        transport.enqueue(theme_page(serde_json::json!([]), Some("more")));
    }
    let client = HttpIssueClient::with_transport(transport, "token".into(), "o", "r");

    let listing = client.list_themes().expect("themes");

    assert!(listing.truncated);
    assert_eq!(client.transport().recorded().len(), 10);

    // The person asked for the rest: as much again is read.
    client.read_themes_further(1);
    assert!(client.list_themes().expect("themes").truncated);
    assert_eq!(client.transport().recorded().len(), 30);

    // Ten answers are left: what goes further fails.
    client.accept_fewer_themes();
    assert!(client.list_themes().expect("what came first").truncated);
}

fn rest_ok(status: u16, body: serde_json::Value) -> HttpResponse {
    HttpResponse {
        status,
        headers: Vec::new(),
        body: body.to_string(),
    }
}

// SPEC gui/theme-management FR-012 and FR-015: GitHub's sub-issue writes name
// the Issue by its id, not by its number.
#[test]
fn a_sub_issue_is_added_moved_and_removed_by_its_id() {
    let transport = FakeTransport::new();
    for (status, reply) in [(201, "added"), (201, "moved"), (200, "removed")] {
        transport.enqueue(rest_ok(200, serde_json::json!({ "id": 9001, "number": 8 })));
        transport.enqueue(rest_ok(status, serde_json::json!({ "title": reply })));
    }
    let client = HttpIssueClient::with_transport(transport, "token".into(), "o", "r");

    client
        .add_sub_issue(IssueNumber(7), IssueNumber(8), false)
        .unwrap();
    client
        .add_sub_issue(IssueNumber(9), IssueNumber(8), true)
        .unwrap();
    client
        .remove_sub_issue(IssueNumber(9), IssueNumber(8))
        .unwrap();

    let requests = client.transport().recorded();
    let sent: Vec<_> = requests
        .iter()
        .map(|request| {
            let path = request.url.split("/repos/").nth(1).unwrap();
            let body = request
                .body
                .as_deref()
                .map(|body| serde_json::from_str::<serde_json::Value>(body).unwrap());
            (request.method, path, body)
        })
        .collect();
    let id = (HttpMethod::Get, "o/r/issues/8", None);
    assert_eq!(
        sent,
        vec![
            id.clone(),
            (
                HttpMethod::Post,
                "o/r/issues/7/sub_issues",
                Some(serde_json::json!({ "sub_issue_id": 9001, "replace_parent": false }))
            ),
            id.clone(),
            (
                HttpMethod::Post,
                "o/r/issues/9/sub_issues",
                Some(serde_json::json!({ "sub_issue_id": 9001, "replace_parent": true }))
            ),
            id,
            (
                HttpMethod::Delete,
                "o/r/issues/9/sub_issue",
                Some(serde_json::json!({ "sub_issue_id": 9001 }))
            ),
        ]
    );
}

#[test]
fn a_refused_sub_issue_write_keeps_the_reason() {
    let transport = FakeTransport::new();
    transport.enqueue(rest_ok(200, serde_json::json!({ "id": 9001, "number": 8 })));
    transport.enqueue(rest_ok(
        422,
        serde_json::json!({ "message": "Sub issue may only have one parent" }),
    ));
    let client = HttpIssueClient::with_transport(transport, "token".into(), "o", "r");

    let error = client
        .add_sub_issue(IssueNumber(7), IssueNumber(8), false)
        .unwrap_err();

    assert!(
        error.to_string().contains("only have one parent"),
        "{error}"
    );
}

#[test]
fn issue_placement_reads_the_parent_and_whether_it_is_a_theme() {
    let transport = FakeTransport::new();
    transport.enqueue(graphql_ok(serde_json::json!({ "repository": { "issue": {
        "number": 8, "state": "OPEN", "labels": { "nodes": [] },
        "subIssuesSummary": { "total": 0 },
        "parent": { "number": 7, "repository": { "nameWithOwner": "O/R" } }
    }}})));
    transport.enqueue(graphql_ok(serde_json::json!({ "repository": { "issue": {
        "number": 7, "state": "CLOSED", "labels": { "nodes": [ { "name": "gwt-theme" } ] },
        "subIssuesSummary": { "total": 0 }, "parent": null
    }}})));
    transport.enqueue(rest_ok(
        200,
        serde_json::json!({ "data": { "repository": { "issue": null } }, "errors": [
            { "type": "NOT_FOUND", "path": ["repository", "issue"], "message": "Could not resolve" }
        ]}),
    ));
    let client = HttpIssueClient::with_transport(transport, "token".into(), "o", "r");

    let issue = client.fetch_issue_placement(IssueNumber(8)).unwrap();
    assert!(!issue.is_theme());
    let parent = issue.parent.unwrap();
    assert_eq!(
        (parent.number, parent.in_repository),
        (IssueNumber(7), true)
    );

    let theme = client.fetch_issue_placement(IssueNumber(7)).unwrap();
    assert!(theme.is_theme());
    assert_eq!((theme.state, theme.parent), (IssueState::Closed, None));

    assert_eq!(
        client.fetch_issue_placement(IssueNumber(99)),
        Err(ApiError::NotFound(IssueNumber(99)))
    );
}

#[test]
fn recent_open_issues_leave_out_pull_requests() {
    let transport = FakeTransport::new();
    transport.enqueue(rest_ok(
        200,
        serde_json::json!([
            { "number": 12, "title": "A pull request", "state": "open", "pull_request": {} },
            { "number": 11, "title": "Work", "body": "Do it.", "state": "open",
              "labels": [ { "name": "bug" } ], "updated_at": "2026-12-24T00:00:00Z" }
        ]),
    ));
    let client = HttpIssueClient::with_transport(transport, "token".into(), "o", "r");

    let issues = client.list_recent_open_issues().unwrap();

    assert_eq!(issues.len(), 1);
    assert_eq!(
        (issues[0].number, issues[0].body.as_str()),
        (IssueNumber(11), "Do it.")
    );
    let request = &client.transport().recorded()[0];
    assert!(request
        .url
        .contains("state=open&sort=created&direction=desc"));
}

// Issue #7644: a theme the PM recorded from the conversation carries the
// `gwt-theme` label and is a theme before any issue sits under it.
#[test]
fn list_themes_includes_recorded_themes_without_sub_issues() {
    let transport = FakeTransport::new();
    transport.enqueue(theme_page(
        serde_json::json!([
            { "number": 5, "title": "Plain", "body": "", "url": "https://github.com/o/r/issues/5",
              "labels": { "nodes": [ { "name": "bug" } ] },
              "subIssuesSummary": { "total": 0, "completed": 0 }, "subIssues": { "nodes": [] } },
            { "number": 6, "title": "Recorded", "body": "From the conversation.",
              "url": "https://github.com/o/r/issues/6",
              "labels": { "nodes": [ { "name": "gwt-theme" } ] },
              "subIssuesSummary": { "total": 0, "completed": 0 }, "subIssues": { "nodes": [] } }
        ]),
        None,
    ));
    let client = HttpIssueClient::with_transport(transport, "token".into(), "o", "r");

    let listing = client.list_themes().expect("themes");

    let numbers: Vec<u64> = listing.themes.iter().map(|theme| theme.number.0).collect();
    assert_eq!(numbers, vec![6]);
    assert_eq!(listing.themes[0].sub_issues_total, 0);
    let request: serde_json::Value =
        serde_json::from_str(client.transport().recorded()[0].body.as_deref().unwrap()).unwrap();
    assert!(request["query"].as_str().unwrap().contains("labels("));
    assert_eq!(gwt_github::client::THEME_LABEL, "gwt-theme");
}

// SPEC gui/theme-management FR-020: the themes that ended come with the first
// page of the open ones, not with a request of their own.
#[test]
fn list_themes_reads_the_closed_themes_with_the_first_page() {
    let transport = FakeTransport::new();
    transport.enqueue(graphql_ok(serde_json::json!({
        "repository": {
            "issues": { "nodes": [], "pageInfo": { "hasNextPage": true, "endCursor": "c" } },
            "ended": { "nodes": [
                { "number": 6, "title": "Stopped", "body": "For now.",
                  "url": "https://github.com/o/r/issues/6",
                  "labels": { "nodes": [ { "name": "gwt-theme" } ] },
                  "subIssuesSummary": { "total": 0, "completed": 0 }, "subIssues": { "nodes": [] } }
            ] }
        }
    })));
    transport.enqueue(theme_page(serde_json::json!([]), None));
    let client = HttpIssueClient::with_transport(transport, "token".into(), "o", "r");

    let listing = client.list_themes().expect("themes");

    assert!(listing.themes.is_empty());
    assert_eq!(listing.ended.len(), 1);
    assert_eq!(listing.ended[0].body, "For now.");
    let asked: Vec<serde_json::Value> = client
        .transport()
        .recorded()
        .iter()
        .map(|request| serde_json::from_str(request.body.as_deref().unwrap()).unwrap())
        .collect();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0]["variables"]["ended"], true);
    assert_eq!(asked[0]["variables"]["label"], "gwt-theme");
    assert_eq!(asked[1]["variables"]["ended"], false);
}
