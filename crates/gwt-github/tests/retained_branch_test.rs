//! pm-self-completion-operations FR-018: put a branch back at the head its
//! merged pull request had. GitHub is the injected [`FakeTransport`] here; no
//! published branch is ever touched.

use gwt_github::client::{
    http::{FakeTransport, HttpIssueClient, HttpMethod, HttpResponse},
    ApiError,
};
use serde_json::{json, Value};

const OPERATION: &str = "branch.restore_retained";
const BRANCH: &str = "work/issue-9910";

fn head() -> String {
    "d".repeat(40)
}

fn response(status: u16, body: Value) -> HttpResponse {
    HttpResponse {
        status,
        headers: Vec::new(),
        body: body.to_string(),
    }
}

fn pull() -> Value {
    json!({"number":9970,"state":"closed","merged":true,
        "head":{"ref":BRANCH,"sha":head(),"repo":{"full_name":"octo/gwt"}},
        "base":{"ref":"develop","repo":{"full_name":"octo/gwt"}}})
}

fn listed(number: u64) -> Value {
    json!({"number":number,"head":{"ref":BRANCH,"repo":{"full_name":"octo/gwt"}}})
}

fn tip(sha: &str) -> HttpResponse {
    response(
        200,
        json!({"ref":format!("refs/heads/{BRANCH}"),"object":{"type":"commit","sha":sha}}),
    )
}

fn absent() -> HttpResponse {
    response(404, json!({"message":"Not Found"}))
}

fn client(responses: Vec<HttpResponse>) -> HttpIssueClient<FakeTransport> {
    let transport = FakeTransport::new();
    for response in responses {
        transport.enqueue(response);
    }
    HttpIssueClient::with_transport(transport, "test-token".into(), "octo", "gwt")
}

fn snapshot(client: &HttpIssueClient<FakeTransport>) -> Result<Value, ApiError> {
    client.pm_settings_snapshot(OPERATION, &json!({"number":9970,"retained_by":"said"}))
}

fn restore(client: &HttpIssueClient<FakeTransport>, before: &Value) -> Result<Value, ApiError> {
    client.pm_settings_mutate(
        OPERATION,
        &json!({"number":9970,"retained_by":"said"}),
        before,
    )
}

fn posts(client: &HttpIssueClient<FakeTransport>) -> Vec<(String, Value)> {
    client
        .transport()
        .recorded()
        .into_iter()
        .filter(|request| request.method != HttpMethod::Get)
        .map(|request| {
            assert_eq!(request.method, HttpMethod::Post);
            let body = serde_json::from_str(request.body.as_deref().unwrap()).unwrap();
            (request.url, body)
        })
        .collect()
}

fn ready() -> Vec<HttpResponse> {
    vec![
        response(200, pull()),
        response(200, json!([listed(9970), listed(9958)])),
        absent(),
    ]
}

#[test]
fn a_missing_branch_is_created_once_at_the_submitted_head_and_read_back() {
    let mut responses = ready();
    responses.push(response(
        201,
        json!({"ref":format!("refs/heads/{BRANCH}"),"object":{"sha":head()}}),
    ));
    responses.push(tip(&head()));
    let client = client(responses);
    let before = snapshot(&client).unwrap();
    assert_eq!(before["repository"], "octo/gwt");
    assert_eq!(before["branch"], BRANCH);
    assert_eq!(before["head_sha"], head());
    assert_eq!(before["current_sha"], Value::Null);
    let after = restore(&client, &before).unwrap();
    assert_eq!(after["created"], true);
    assert_eq!(after["current_sha"], head());
    let urls: Vec<String> = client
        .transport()
        .recorded()
        .into_iter()
        .map(|request| request.url)
        .collect();
    let root = "https://api.github.com/repos/octo/gwt";
    assert_eq!(urls[0], format!("{root}/pulls/9970"));
    assert!(urls[1].starts_with(&format!(
        "{root}/pulls?state=all&head=octo%3Awork%2Fissue-9910&"
    )));
    assert_eq!(urls[2], format!("{root}/git/ref/heads/{BRANCH}"));
    assert_eq!(urls[4], urls[2]);
    assert_eq!(
        posts(&client),
        [(
            format!("{root}/git/refs"),
            json!({"ref":format!("refs/heads/{BRANCH}"),"sha":head()})
        )]
    );
}

#[test]
fn a_branch_already_at_the_head_is_left_alone() {
    let mut responses = ready();
    responses[2] = tip(&head());
    let client = client(responses);
    let before = snapshot(&client).unwrap();
    assert_eq!(before["current_sha"], head());
    let after = restore(&client, &before).unwrap();
    assert_eq!(after["created"], false);
    assert!(posts(&client).is_empty());
}

#[test]
fn what_cannot_be_proven_is_refused_without_a_write() {
    let changed = |pointer: &str, value: Value| {
        let mut pull = pull();
        *pull.pointer_mut(pointer).unwrap() = value;
        pull
    };
    for (pull, expected) in [
        (changed("/merged", json!(false)), "not merged"),
        (changed("/head/repo", Value::Null), "another repository"),
        (
            changed("/head/repo/full_name", json!("fork/gwt")),
            "another repository",
        ),
        (
            changed("/base/repo/full_name", json!("other/gwt")),
            "another repository",
        ),
        (changed("/number", json!(1)), "another pull request"),
        (changed("/head/sha", json!("HEAD")), "submitted head"),
        (changed("/head/ref", json!("develop")), "work/"),
        (changed("/head/ref", json!("release/9.1")), "work/"),
        (changed("/head/ref", json!("work/../main")), "work/"),
        (changed("/base/ref", json!(BRANCH)), "merges into"),
    ] {
        let client = client(vec![response(200, pull.clone())]);
        let error = snapshot(&client).unwrap_err().to_string();
        assert!(error.contains(expected), "{error}: {pull}");
        assert_eq!(client.transport().recorded().len(), 1, "{pull}");
    }
    for (list, tip, expected) in [
        (
            response(200, json!([listed(9980), listed(9970)])),
            absent(),
            "#9980",
        ),
        (response(200, json!([])), absent(), "last pull request"),
        (
            response(200, json!([listed(9970)])),
            tip(&"e".repeat(40)),
            "another commit",
        ),
        (
            response(200, json!([listed(9970)])),
            response(500, json!({"message":"down"})),
            "HTTP 500",
        ),
        (
            response(200, json!([listed(9970)])),
            response(
                200,
                json!({"ref":"refs/heads/other","object":{"sha":head()}}),
            ),
            "could not be read",
        ),
    ] {
        let client = client(vec![response(200, pull()), list, tip]);
        let error = snapshot(&client).unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
        assert!(posts(&client).is_empty());
    }
}

/// Another writer may be faster, and an answer may get lost. What is on GitHub
/// afterwards decides, and the request is never sent again.
#[test]
fn a_create_that_failed_is_settled_by_reading_and_not_by_another_create() {
    let exists = || response(422, json!({"message":"Reference already exists"}));
    let lost = || response(502, json!({"message":"answer lost"}));
    for (answer, then, expected) in [
        (exists(), tip(&head()), Ok(())),
        (exists(), tip(&"e".repeat(40)), Err("another commit")),
        (
            response(422, json!({"message":"Object does not exist"})),
            absent(),
            Err("Object does not exist"),
        ),
        (lost(), tip(&head()), Ok(())),
        (lost(), absent(), Err("HTTP 502")),
        (
            response(201, json!({})),
            response(500, json!({"message":"down"})),
            Err("send the same call again"),
        ),
    ] {
        let client = client(ready());
        let before = snapshot(&client).unwrap();
        client.transport().enqueue(answer);
        client.transport().enqueue(then);
        match (restore(&client, &before), expected) {
            (Ok(after), Ok(())) => {
                assert_eq!(after["current_sha"], head());
                assert_eq!(after["created"], false, "gwt cannot say it was its own");
            }
            (Err(error), Err(expected)) => {
                let error = error.to_string();
                assert!(error.contains(expected), "{error}");
            }
            (result, _) => panic!("unexpected {result:?}"),
        }
        assert_eq!(posts(&client).len(), 1);
    }
}

#[test]
fn only_a_pull_request_and_the_proof_can_be_named() {
    for params in [
        json!({}),
        json!({"number":0}),
        json!({"number":"9970"}),
        json!({"number":9970,"retained_by":""}),
        json!({"number":9970,"retained_by":7}),
        json!({"number":9970,"branch":"main"}),
        json!({"number":9970,"sha":head()}),
        json!({"number":9970,"force":true}),
    ] {
        let client = client(Vec::new());
        assert!(
            client.pm_settings_snapshot(OPERATION, &params).is_err(),
            "{params}"
        );
        assert!(client.transport().recorded().is_empty());
    }
}
