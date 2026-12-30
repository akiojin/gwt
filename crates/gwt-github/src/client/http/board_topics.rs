//! GraphQL calls behind the canonical Board
//! (board-remote-discussion-sync FR-019, FR-020).
//!
//! One probe per round answers "may we post here, did a topic appear, did one
//! change"; bodies are read only past the caller's cursors. A Discussion's
//! activity order is a hint, not a guarantee, so the caller also revisits
//! known topics through [`HttpIssueClient::board_topic_delta`], which compares
//! the last reply of every thread instead of trusting that order.

use super::*;

const PROBE: &str = r#"query($owner: String!, $repo: String!, $after: String) {
    repository(owner: $owner, name: $repo) {
        id visibility viewerPermission hasDiscussionsEnabled
        fresh: discussions(first: 50, after: $after, orderBy: {field: CREATED_AT, direction: ASC}) {
            nodes { id number url body author { login __typename } authorAssociation }
            pageInfo { endCursor hasNextPage }
        }
        active: discussions(first: 50, orderBy: {field: UPDATED_AT, direction: DESC}) {
            nodes { id updatedAt comments { totalCount } }
        }
    }
    rateLimit { cost remaining resetAt }
}"#;

pub(super) const TOPIC_DELTA: &str = r#"query($owner: String!, $repo: String!, $number: Int!, $after: String, $before: String) {
    repository(owner: $owner, name: $repo) {
        discussion(number: $number) {
            id
            fresh: comments(first: 50, after: $after) {
                nodes {
                    id body author { login __typename } createdAt includesCreatedEdit lastEditedAt authorAssociation
                    replies(first: 50) {
                        nodes { id body author { login __typename } createdAt includesCreatedEdit lastEditedAt authorAssociation }
                        pageInfo { endCursor hasNextPage }
                    }
                }
                pageInfo { endCursor hasNextPage }
            }
            threads: comments(last: 100, before: $before) {
                nodes { id replies(last: 1) { nodes { id } } }
                pageInfo { startCursor hasPreviousPage }
            }
        }
    }
    rateLimit { cost remaining resetAt }
}"#;

const REPLIES: &str = r#"query($id: ID!, $after: String) {
    node(id: $id) {
        ... on DiscussionComment {
            replies(first: 100, after: $after) {
                nodes { id body author { login __typename } createdAt includesCreatedEdit lastEditedAt authorAssociation }
                pageInfo { endCursor hasNextPage }
            }
        }
    }
    rateLimit { cost remaining resetAt }
}"#;

pub(super) const COMMENT: &str = r#"query($id: ID!, $owner: String!, $repo: String!) {
    repository(owner: $owner, name: $repo) { hasDiscussionsEnabled }
    node(id: $id) {
        ... on DiscussionComment {
            id body author { login __typename } createdAt includesCreatedEdit lastEditedAt authorAssociation
        }
    }
    rateLimit { cost remaining resetAt }
}"#;

const CATEGORIES: &str = r#"query($owner: String!, $repo: String!) {
    repository(owner: $owner, name: $repo) {
        discussionCategories(first: 100) { nodes { id name isAnswerable } }
    }
    rateLimit { cost remaining resetAt }
}"#;

const CREATE_TOPIC: &str = r#"mutation($repositoryId: ID!, $categoryId: ID!, $title: String!, $body: String!) {
    createDiscussion(input: {repositoryId: $repositoryId, categoryId: $categoryId, title: $title, body: $body}) {
        discussion { id number url }
    }
}"#;

const ADD_COMMENT: &str = r#"mutation($discussionId: ID!, $replyToId: ID, $body: String!) {
    addDiscussionComment(input: {discussionId: $discussionId, replyToId: $replyToId, body: $body}) {
        comment { id }
    }
}"#;

/// What the signed-in account may do in the repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardRepository {
    pub id: String,
    /// `PUBLIC`, `PRIVATE` or `INTERNAL`: who can read what the Board shares.
    pub visibility: String,
    pub discussions_enabled: bool,
    /// Write access or better. Anyone may comment on a public repository, but
    /// gwt neither posts to nor trusts a repository its user does not work in.
    pub can_write: bool,
}

/// A Discussion opened by a repository-trusted author.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardTopicHead {
    pub id: String,
    pub number: u64,
    pub url: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardTopicActivity {
    pub id: String,
    pub updated_at: String,
    pub comments: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardProbe {
    pub repository: BoardRepository,
    /// Trusted Discussions created after the cursor, oldest first.
    pub fresh: Vec<BoardTopicHead>,
    /// Cursor past every Discussion of this page, trusted or not.
    pub cursor: Option<String>,
    pub has_next_page: bool,
    /// Most recently active Discussions, for change detection only.
    pub active: Vec<BoardTopicActivity>,
}

/// Replies of one thread past the caller's cursor.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BoardReplies {
    pub replies: Vec<DiscussionComment>,
    pub cursor: Option<String>,
    pub has_next_page: bool,
    /// Last reply of the page, trusted or not.
    pub last_id: Option<String>,
}

/// A thread opened after the caller's cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardThread {
    pub id: String,
    /// `None` when the comment itself has no repository-trusted author.
    pub comment: Option<DiscussionComment>,
    pub replies: BoardReplies,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardTopicDelta {
    pub discussion_id: String,
    pub fresh: Vec<BoardThread>,
    pub cursor: Option<String>,
    pub has_next_page: bool,
    /// Every thread of this page with its last reply, for change detection.
    pub threads: Vec<(String, Option<String>)>,
    /// Cursor of the previous page of `threads`, when there is one.
    pub older_threads: Option<String>,
}

impl<T: HttpTransport> HttpIssueClient<T> {
    pub fn board_probe(&self, after: Option<&str>) -> Result<BoardProbe, ApiError> {
        let operation = "board probe";
        let value = self.board_graphql(
            PROBE,
            json!({"owner": self.owner, "repo": self.repo, "after": after}),
        )?;
        let repository = object(&value, "/data/repository", operation)?;
        let (nodes, has_next_page, cursor) = page_connection(repository, &["fresh"], operation)?;
        let fresh = nodes
            .iter()
            .filter(|node| is_trusted(node))
            .map(|node| {
                Ok(BoardTopicHead {
                    id: nonempty(node, "id", operation)?,
                    number: required_u64(node, "number", operation)?,
                    url: required_string(node, "url", operation)?,
                    body: required_string(node, "body", operation)?,
                })
            })
            .collect::<Result<Vec<_>, ApiError>>()?;
        let active = object(repository, "/active", operation)?
            .get("nodes")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid(operation, "active.nodes missing"))?
            .iter()
            .map(|node| {
                Ok(BoardTopicActivity {
                    id: nonempty(node, "id", operation)?,
                    updated_at: required_string(node, "updatedAt", operation)?,
                    comments: node
                        .pointer("/comments/totalCount")
                        .and_then(Value::as_u64)
                        .ok_or_else(|| invalid(operation, "comments.totalCount missing"))?,
                })
            })
            .collect::<Result<Vec<_>, ApiError>>()?;
        Ok(BoardProbe {
            repository: BoardRepository {
                id: nonempty(repository, "id", operation)?,
                visibility: required_string(repository, "visibility", operation)?,
                discussions_enabled: repository
                    .get("hasDiscussionsEnabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| invalid(operation, "hasDiscussionsEnabled missing"))?,
                can_write: matches!(
                    repository.get("viewerPermission").and_then(Value::as_str),
                    Some("ADMIN" | "MAINTAIN" | "WRITE")
                ),
            },
            fresh,
            cursor: next_cursor(cursor, has_next_page, operation)?,
            has_next_page,
            active,
        })
    }

    /// Threads opened after `after`, plus the last reply of up to 100 threads
    /// (the newest, or those before `before`). `None` when the Discussion was
    /// deleted.
    pub fn board_topic_delta(
        &self,
        number: u64,
        after: Option<&str>,
        before: Option<&str>,
    ) -> Result<Option<BoardTopicDelta>, ApiError> {
        let operation = "board topic";
        let value = self.board_graphql(
            TOPIC_DELTA,
            json!({"owner": self.owner, "repo": self.repo, "number": number, "after": after, "before": before}),
        )?;
        if value
            .pointer("/data/repository/discussion")
            .is_some_and(Value::is_null)
        {
            return Ok(None);
        }
        let discussion = object(&value, "/data/repository/discussion", operation)?;
        let (nodes, has_next_page, cursor) = page_connection(discussion, &["fresh"], operation)?;
        let fresh = nodes
            .iter()
            .map(|node| {
                Ok(BoardThread {
                    id: nonempty(node, "id", operation)?,
                    comment: comment(node, operation)?,
                    replies: replies(node, operation)?,
                })
            })
            .collect::<Result<Vec<_>, ApiError>>()?;
        let threads = object(discussion, "/threads", operation)?;
        let info = object(threads, "/pageInfo", operation)?;
        let older_threads = match info.get("hasPreviousPage").and_then(Value::as_bool) {
            Some(true) => Some(nonempty(info, "startCursor", operation)?),
            Some(false) => None,
            None => return Err(invalid(operation, "threads.pageInfo invalid")),
        };
        let threads = threads
            .get("nodes")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid(operation, "threads.nodes missing"))?
            .iter()
            .map(|node| {
                Ok((
                    nonempty(node, "id", operation)?,
                    node.pointer("/replies/nodes/0/id")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                ))
            })
            .collect::<Result<Vec<_>, ApiError>>()?;
        Ok(Some(BoardTopicDelta {
            discussion_id: nonempty(discussion, "id", operation)?,
            fresh,
            cursor: next_cursor(cursor, has_next_page, operation)?,
            has_next_page,
            threads,
            older_threads,
        }))
    }

    /// Replies of one thread past `after`.
    pub fn board_replies(
        &self,
        comment_id: &str,
        after: Option<&str>,
    ) -> Result<BoardReplies, ApiError> {
        let operation = "board replies";
        let value = self.board_graphql(REPLIES, json!({"id": comment_id, "after": after}))?;
        replies(object(&value, "/data/node", operation)?, operation)
    }

    /// Whether the comment is still there, as its author wrote it. An error
    /// when this account cannot see the Discussions of the repository: that
    /// looks the same as a comment that was removed.
    pub fn is_as_written(&self, comment_id: &str) -> Result<bool, ApiError> {
        let operation = "board comment";
        let value = self.board_graphql(
            COMMENT,
            json!({"id": comment_id, "owner": self.owner, "repo": self.repo}),
        )?;
        let shown = value.pointer("/data/repository/hasDiscussionsEnabled");
        if shown != Some(&Value::Bool(true)) {
            return Err(invalid(operation, "the Discussions cannot be read"));
        }
        match value.pointer("/data/node") {
            Some(Value::Null) => Ok(false),
            Some(node) => {
                Ok(comment(node, operation)?.is_some_and(|it| it.as_written && it.by_person))
            }
            None => Err(invalid(operation, "/data/node missing")),
        }
    }

    /// Category id by id or name. Question categories are skipped: their
    /// answer state would put a second ending next to the Board's own.
    pub fn board_category(&self, category: &str) -> Result<Option<String>, ApiError> {
        let operation = "board category";
        let value =
            self.board_graphql(CATEGORIES, json!({"owner": self.owner, "repo": self.repo}))?;
        let nodes = value
            .pointer("/data/repository/discussionCategories/nodes")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid(operation, "discussionCategories.nodes missing"))?;
        for node in nodes {
            let id = nonempty(node, "id", operation)?;
            let name = required_string(node, "name", operation)?;
            let answerable = node.get("isAnswerable").and_then(Value::as_bool) == Some(true);
            if !answerable && (id == category || name.eq_ignore_ascii_case(category)) {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    pub fn create_board_topic(
        &self,
        repository_id: &str,
        category_id: &str,
        title: &str,
        body: &str,
    ) -> Result<CreatedDiscussion, ApiError> {
        let operation = "create board topic";
        let value = self.board_graphql(
            CREATE_TOPIC,
            json!({"repositoryId": repository_id, "categoryId": category_id, "title": title, "body": body}),
        )?;
        let created = object(&value, "/data/createDiscussion/discussion", operation)?;
        Ok(CreatedDiscussion {
            id: nonempty(created, "id", operation)?,
            number: required_u64(created, "number", operation)?,
            url: required_string(created, "url", operation)?,
        })
    }

    /// Post a thread (`reply_to: None`) or a reply; returns the comment id.
    pub fn add_board_comment(
        &self,
        discussion_id: &str,
        reply_to: Option<&str>,
        body: &str,
    ) -> Result<String, ApiError> {
        let operation = "add board comment";
        let value = self.board_graphql(
            ADD_COMMENT,
            json!({"discussionId": discussion_id, "replyToId": reply_to, "body": body}),
        )?;
        nonempty(
            object(&value, "/data/addDiscussionComment/comment", operation)?,
            "id",
            operation,
        )
    }

    fn board_graphql(&self, query: &str, variables: Value) -> Result<Value, ApiError> {
        self.graphql_for(Some("board"), query, variables)
    }
}

fn invalid(operation: &str, message: &str) -> ApiError {
    ApiError::Parse {
        operation: operation.to_string(),
        message: message.to_string(),
    }
}

fn object<'a>(value: &'a Value, pointer: &str, operation: &str) -> Result<&'a Value, ApiError> {
    value
        .pointer(pointer)
        .filter(|value| value.is_object())
        .ok_or_else(|| invalid(operation, &format!("{pointer} missing or invalid")))
}

fn nonempty(value: &Value, field: &str, operation: &str) -> Result<String, ApiError> {
    let text = required_string(value, field, operation)?;
    if text.is_empty() {
        return Err(invalid(operation, &format!("{field} is empty")));
    }
    Ok(text)
}

fn next_cursor(
    cursor: Option<&str>,
    has_next_page: bool,
    operation: &str,
) -> Result<Option<String>, ApiError> {
    match cursor.filter(|cursor| !cursor.is_empty()) {
        None if has_next_page => Err(invalid(operation, "endCursor missing")),
        cursor => Ok(cursor.map(str::to_string)),
    }
}

/// A post can close an escalation or wake the PM, so only people who can
/// already write to the repository are read (FR-008, FR-015).
fn is_trusted(node: &Value) -> bool {
    super::graphql_author_is_trusted(node)
}

fn comment(node: &Value, operation: &str) -> Result<Option<DiscussionComment>, ApiError> {
    if !is_trusted(node) {
        return Ok(None);
    }
    let created_at = required_string(node, "createdAt", operation)?;
    Ok(Some(DiscussionComment {
        id: nonempty(node, "id", operation)?,
        body: required_string(node, "body", operation)?,
        author: node
            .pointer("/author/login")
            .and_then(Value::as_str)
            .filter(|author| !author.is_empty())
            .ok_or_else(|| invalid(operation, "author.login missing"))?
            .to_string(),
        created_at: UtcTimestamp::parse_rfc3339(&created_at)
            .ok_or_else(|| invalid(operation, "createdAt invalid"))?,
        as_written: node.get("includesCreatedEdit") == Some(&Value::Bool(false))
            && node.get("lastEditedAt") == Some(&Value::Null),
        by_person: node.pointer("/author/__typename") == Some(&json!("User")),
    }))
}

fn replies(node: &Value, operation: &str) -> Result<BoardReplies, ApiError> {
    let (nodes, has_next_page, cursor) = page_connection(node, &["replies"], operation)?;
    Ok(BoardReplies {
        replies: nodes
            .iter()
            .filter_map(|node| comment(node, operation).transpose())
            .collect::<Result<Vec<_>, _>>()?,
        cursor: next_cursor(cursor, has_next_page, operation)?,
        has_next_page,
        last_id: nodes
            .last()
            .map(|node| nonempty(node, "id", operation))
            .transpose()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(responses: &[Value]) -> HttpIssueClient<FakeTransport> {
        let client =
            HttpIssueClient::with_transport(FakeTransport::new(), "token".into(), "octo", "gwt");
        for response in responses {
            client.transport().enqueue(HttpResponse {
                status: 200,
                headers: vec![],
                body: response.to_string(),
            });
        }
        client
    }

    fn sent(client: &HttpIssueClient<FakeTransport>, index: usize) -> Value {
        serde_json::from_str(client.transport().recorded()[index].body.as_ref().unwrap()).unwrap()
    }

    fn post(id: &str, association: &str) -> Value {
        json!({
            "id": id, "body": format!("body {id}"), "author": {"login": "someone"},
            "createdAt": "2026-12-24T00:00:00Z", "authorAssociation": association
        })
    }

    #[test]
    fn a_comment_counts_as_written_only_when_github_says_that_nobody_edited_it() {
        let marked = |edit: Value, at: Value| {
            let mut node = post("C_1", "MEMBER");
            node["includesCreatedEdit"] = edit;
            node["lastEditedAt"] = at;
            node["author"]["__typename"] = json!("User");
            node
        };
        let seen = json!({"hasDiscussionsEnabled": true});
        let mut app = marked(json!(false), json!(null));
        app["author"]["__typename"] = json!("Bot");
        let mut stranger = marked(json!(false), json!(null));
        stranger["authorAssociation"] = json!("NONE");
        for (node, as_written) in [
            (marked(json!(false), json!(null)), true),
            (marked(json!(true), json!(null)), false),
            (marked(json!(false), json!("2026-12-24T00:00:00Z")), false),
            (marked(json!(null), json!(null)), false),
            (post("C_1", "MEMBER"), false),
            (stranger, false),
            (app, false),
            // Removed.
            (Value::Null, false),
        ] {
            let client = client(&[json!({"data": {"repository": seen, "node": node}})]);
            assert_eq!(client.is_as_written("C_1").unwrap(), as_written);
        }
        let missing = |path: Value| {
            json!({"data": {"repository": seen, "node": null},
                "errors": [{"type": "NOT_FOUND", "path": path, "message": "gone"}]})
        };
        let client = client(&[
            missing(json!(["node"])),
            missing(json!(["node", "author"])),
            json!({"data": {"repository": seen}}),
            // Signed in as somebody who cannot see the repository, or its
            // Discussions are off.
            json!({"data": {"repository": null, "node": null}}),
            json!({"data": {"repository": {"hasDiscussionsEnabled": false}, "node": null}}),
        ]);
        assert_eq!(client.is_as_written("C_1"), Ok(false));
        for _ in 0..4 {
            assert!(client.is_as_written("C_1").is_err());
        }
    }

    fn page(nodes: Vec<Value>, cursor: Option<&str>, more: bool) -> Value {
        json!({"nodes": nodes, "pageInfo": {"endCursor": cursor, "hasNextPage": more}})
    }

    fn probe(permission: &str, fresh: Value) -> Value {
        json!({"data": {"repository": {
            "id": "R_1", "visibility": "PUBLIC", "viewerPermission": permission,
            "hasDiscussionsEnabled": true, "fresh": fresh,
            "active": {"nodes": [{"id": "D_9", "updatedAt": "t", "comments": {"totalCount": 4}}]}
        }}})
    }

    #[test]
    fn probe_keeps_trusted_topics_but_moves_the_cursor_past_every_topic() {
        let topic = |id: &str, association: &str| {
            json!({
                "id": id, "number": 7, "url": "https://github.com/octo/gwt/discussions/7",
                "body": "b", "authorAssociation": association
            })
        };
        let fresh = page(
            vec![topic("D_1", "OWNER"), topic("D_2", "NONE")],
            Some("after-both"),
            false,
        );
        let client = client(&[probe("WRITE", fresh.clone()), probe("READ", fresh)]);
        let first = client.board_probe(Some("before")).unwrap();
        assert_eq!(first.fresh.len(), 1);
        assert_eq!(first.fresh[0].id, "D_1");
        assert_eq!(first.cursor.as_deref(), Some("after-both"));
        assert_eq!(first.active[0].comments, 4);
        assert!(first.repository.can_write);
        assert_eq!(sent(&client, 0)["variables"]["after"], "before");
        // Reading a public repository is not permission to post in it.
        assert!(!client.board_probe(None).unwrap().repository.can_write);
    }

    #[test]
    fn topic_delta_reports_untrusted_threads_without_their_text() {
        let mut trusted = post("C_1", "MEMBER");
        trusted["replies"] = page(
            vec![post("R_1", "OWNER"), post("R_2", "NONE")],
            Some("r2"),
            true,
        );
        let mut stranger = post("C_2", "NONE");
        stranger["replies"] = page(vec![post("R_3", "OWNER")], Some("r3"), false);
        let client = client(&[json!({"data": {"repository": {"discussion": {
            "id": "D_1", "fresh": page(vec![trusted, stranger], Some("c2"), false),
            "threads": {
                "nodes": [
                    {"id": "C_0", "replies": {"nodes": [{"id": "R_0"}]}},
                    {"id": "C_1", "replies": {"nodes": []}}
                ],
                "pageInfo": {"startCursor": "c0", "hasPreviousPage": true}
            }
        }}}})]);
        let delta = client
            .board_topic_delta(7, Some("c0"), None)
            .unwrap()
            .unwrap();
        let first = &delta.fresh[0];
        assert_eq!(first.comment.as_ref().unwrap().author, "someone");
        assert_eq!(first.replies.replies.len(), 1);
        assert_eq!(first.replies.last_id.as_deref(), Some("R_2"));
        assert!(first.replies.has_next_page);
        assert!(delta.fresh[1].comment.is_none());
        assert_eq!(delta.fresh[1].replies.replies.len(), 1);
        assert_eq!(delta.older_threads.as_deref(), Some("c0"));
        assert_eq!(
            delta.threads,
            [
                ("C_0".to_string(), Some("R_0".to_string())),
                ("C_1".to_string(), None)
            ]
        );
    }

    #[test]
    fn writes_name_the_thread_and_charge_their_own_budget_source() {
        let temp = tempfile::tempdir().unwrap();
        let ledger = gwt_core::github_budget::BudgetLedger::at(temp.path());
        let gate = Box::leak(Box::new(gwt_core::github_quota::QuotaGate::default()));
        let client = client(&[
            json!({"data": {"repository": {"discussionCategories": {"nodes": [
                {"id": "Q", "name": "General", "isAnswerable": true},
                {"id": "G", "name": "general", "isAnswerable": false}
            ]}}}}),
            json!({"data": {"addDiscussionComment": {"comment": {"id": "R_9"}}}}),
            json!({"data": {"createDiscussion": {"discussion":
                {"id": "D_2", "number": 8, "url": "https://github.com/octo/gwt/discussions/8"}}}}),
        ])
        .with_budget(ledger.clone(), gate);
        assert_eq!(
            client.board_category("General").unwrap().as_deref(),
            Some("G")
        );
        assert_eq!(
            client
                .add_board_comment("D_1", Some("C_1"), "text")
                .unwrap(),
            "R_9"
        );
        assert_eq!(
            sent(&client, 1)["variables"],
            json!({"discussionId": "D_1", "replyToId": "C_1", "body": "text"})
        );
        assert_eq!(
            client
                .create_board_topic("R", "G", "t", "b")
                .unwrap()
                .number,
            8
        );
        let usage = ledger.snapshot(SystemTime::now().into());
        assert_eq!(usage.local["graphql"].calls_last_hour, 3);
        assert!(
            format!("{usage:?}").contains("graphql [board]"),
            "the Board's share must be readable on its own: {usage:?}"
        );
    }

    #[test]
    fn a_deleted_topic_is_absent_but_an_unreadable_one_is_an_error() {
        let missing = |path: Value| {
            json!({"data": {"repository": {"discussion": null}},
                "errors": [{"type": "NOT_FOUND", "path": path, "message": "gone"}]})
        };
        let client = client(&[
            missing(json!(["repository", "discussion"])),
            missing(json!(["repository"])),
        ]);
        assert_eq!(client.board_topic_delta(7, None, None), Ok(None));
        assert!(client.board_topic_delta(7, None, None).is_err());
    }

    #[test]
    fn a_page_without_its_cursor_is_an_error_instead_of_a_repeat() {
        let client = client(&[probe("ADMIN", page(vec![], None, true))]);
        assert!(matches!(
            client.board_probe(None),
            Err(ApiError::Parse { .. })
        ));
    }
}
