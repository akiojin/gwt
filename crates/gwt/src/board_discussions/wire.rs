//! How a Board post looks on GitHub Discussions.
//!
//! A comment starts with one hidden line of metadata, followed by a readable
//! heading and the post itself. Everything that leaves the machine passes the
//! privacy masks here, and what only means something on this machine (Session
//! ids, worktree form, recovery ids) is not sent at all.

use std::{path::Path, sync::OnceLock};

use gwt_core::{
    coordination::{
        AuthorKind, BoardConclusionAct, BoardDiscussionAct, BoardEntry, BoardEntryKind,
        BoardMention, BoardMentionTargetKind, Introduction, PersonQuestion,
    },
    feedback::mask_shared_text,
    timestamp::UtcTimestamp,
};
use gwt_github::client::http::DiscussionComment;
use serde::{Deserialize, Serialize};

const POST: &str = "<!-- gwt-board:v2 ";
const TOPIC: &str = "<!-- gwt-board-topic:v2 ";
const END: &str = " -->";
const BODY: &str = "<!-- gwt-board-body -->";
/// GitHub refuses bodies over 65,536 characters; leave room for the metadata.
const MAX_BODY_BYTES: usize = 60_000;
const UNSAFE_STAMP: &str = "unsafe_writer_stamp";
const REMOTE_COMMENT_ID: &str = "github-discussion-comment:";

/// The Discussion a post belongs to: one per Issue, plus one for the posts of
/// a project that concern no Issue (FR-006).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TopicKey {
    Issue(u64),
    Project,
}

impl TopicKey {
    pub fn of(owners: &[String]) -> Self {
        owners
            .iter()
            .find_map(|owner| {
                let owner = owner.trim();
                let owner = owner.strip_prefix("SPEC-").unwrap_or(owner);
                owner.trim_start_matches('#').parse().ok()
            })
            .map_or(Self::Project, Self::Issue)
    }
}

#[derive(Serialize, Deserialize)]
struct TopicMeta {
    topic: TopicKey,
}

pub fn topic_title(key: TopicKey, issue_title: Option<&str>, root: &Path) -> String {
    let title = match (key, issue_title) {
        (TopicKey::Issue(number), Some(title)) => {
            format!("#{number} {}", one_line(&mask_shared_text(title, root)))
        }
        (TopicKey::Issue(number), None) => format!("#{number}"),
        (TopicKey::Project, _) => "gwt Board".to_string(),
    };
    title.chars().take(100).collect()
}

pub fn topic_body(key: TopicKey) -> String {
    let meta = hidden_json(&TopicMeta { topic: key });
    let about = match key {
        TopicKey::Issue(number) => format!("Agent posts about #{number}, shared by gwt."),
        TopicKey::Project => "Agent posts that concern no single Issue, shared by gwt.".into(),
    };
    format!("{TOPIC}{meta}{END}\n{about}")
}

pub fn read_topic(body: &str) -> Option<TopicKey> {
    let (meta, _) = body.trim_start().strip_prefix(TOPIC)?.split_once(END)?;
    Some(serde_json::from_str::<TopicMeta>(meta).ok()?.topic)
}

/// Kinds outside the fixed allowlist travel only as part of this record.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ClosedQuestion {
    question_id: String,
}

#[derive(Serialize, Deserialize)]
struct Meta {
    id: String,
    kind: BoardEntryKind,
    author_kind: AuthorKind,
    author: String,
    created_at: UtcTimestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    closed_question: Option<ClosedQuestion>,
    /// Beside `closed_question`, which lets a gwt that knows no questions to a
    /// person read the post too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    person_question: Option<PersonQuestion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    discussion: Option<BoardDiscussionAct>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    conclusion: Option<BoardConclusionAct>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    resolves: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    topics: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    owners: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    targets: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    mentions: Vec<BoardMention>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    audience: Vec<String>,
}

/// Old writers included the short session in the heading, even for plain
/// text. They also copied any signatures in the body verbatim.
pub fn may_have_legacy_stamp(entry: &BoardEntry) -> bool {
    entry.origin_session_id.is_some()
        || crate::session_launch::board_post_content(&entry.body)
            .map_or(true, |(_, legacy)| legacy)
}

/// Posts that cannot be shared safely or fit one comment stay local.
pub fn encode(entry: &BoardEntry, question: Option<&str>, root: &Path) -> Result<String, String> {
    let (body, _) = crate::session_launch::board_post_content(&entry.body)
        .map_err(|_| UNSAFE_STAMP.to_string())?;
    crate::process::say_local_names().map_err(|error| error.to_string())?;
    let mask = |text: &str| {
        gwt_core::public_identity::hide_private_places(&mask_shared_text(text, root))
    };
    let mask_all = |values: &[String]| values.iter().map(|value| mask(value)).collect::<Vec<_>>();
    let optional = |value: &Option<String>| value.as_deref().map(mask);
    // References are typed by the author too, so only what is one leaves.
    let reference = |id: &str| is_entry_id(id) && mask(id) == id;
    let asked = entry
        .person_question
        .iter()
        .map(|asked| &*asked.question_id);
    if !question.into_iter().chain(asked).all(reference) {
        return Err("bad_reference".into());
    }
    let meta = Meta {
        id: entry.id.clone(),
        kind: entry.kind.clone(),
        author_kind: entry.author_kind.clone(),
        author: mask(&entry.author),
        created_at: entry.created_at,
        closed_question: question.map(|id| ClosedQuestion {
            question_id: id.to_string(),
        }),
        person_question: entry
            .person_question
            .clone()
            .map(|question| PersonQuestion {
                to: optional(&question.to),
                introduces: question.introduces.map(|it| Introduction {
                    name: mask(&it.name),
                    ..it
                }),
                ..question
            }),
        discussion: entry
            .discussion
            .clone()
            .filter(|act| act_ids(act).into_iter().all(reference))
            .map(|act| mask_act(act, &mask)),
        conclusion: entry
            .conclusion
            .clone()
            .filter(|act| conclusion_id(act).is_none_or(reference))
            .map(|act| mask_conclusion(act, &mask)),
        parent: entry.parent_id.clone().filter(|id| reference(id)),
        resolves: entry
            .resolves_entry_ids
            .iter()
            .filter(|id| reference(id))
            .cloned()
            .collect(),
        title: optional(&entry.title),
        title_summary: optional(&entry.title_summary),
        state: optional(&entry.state),
        agent: optional(&entry.origin_agent_id),
        // Agents have no names any more; an earlier gwt wrote one (work-slots FR-003).
        agent_name: None,
        branch: optional(&entry.origin_branch),
        topics: mask_all(&entry.related_topics),
        owners: mask_all(&entry.related_owners),
        targets: mask_all(&entry.target_owners),
        mentions: entry
            .mentions
            .iter()
            .filter(|mention| mention.target_kind != BoardMentionTargetKind::Session)
            .map(|mention| BoardMention {
                target: mask(&mention.target),
                label: mention.label.as_deref().map(mask),
                ..mention.clone()
            })
            .collect(),
        audience: mask_all(&entry.audience),
    };
    let label = match (question, &entry.discussion) {
        (None, _) => entry.kind.as_str().to_string(),
        (Some(id), _) if id == entry.id => match entry
            .person_question
            .as_ref()
            .and_then(|question| question.to.as_deref())
        {
            Some(to) => format!("question for {}", heading(to)),
            None => "closed question".to_string(),
        },
        (_, Some(BoardDiscussionAct::CloseQuestion { .. })) => "closing".to_string(),
        _ => "answer".to_string(),
    };
    // One App writes for everyone, so the heading says who spoke.
    let author = heading(&mask(&entry.author));
    let mut comment = format!(
        "{POST}{}{END}\n**{author}** · {label}\n",
        hidden_json(&meta),
    );
    if let Some(title) = &meta.title {
        comment.push_str(&format!("\n### {}\n", heading(title)));
    }
    comment.push_str(&format!("\n{BODY}\n{}", quiet_mentions(&mask(&body))));
    if comment.len() > MAX_BODY_BYTES {
        return Err("too_long".into());
    }
    // A fragment pasted into a heading or metadata is not a removable pair.
    // hidden_json escapes the opening angle bracket in the metadata.
    static STAMP_FRAGMENT: OnceLock<regex::Regex> = OnceLock::new();
    let fragment = STAMP_FRAGMENT.get_or_init(|| {
        regex::Regex::new(r"(?i)(?:<|\\u003c)!--\s*gwt-agent-work|(?:·\s*|[（(])session\s+[\w-]{8}")
            .expect("Board writer stamp fragments")
    });
    if fragment.is_match(&comment) {
        return Err(UNSAFE_STAMP.into());
    }
    Ok(comment)
}

/// Ids of Board entries: gwt's own, or a comment a person wrote on GitHub.
fn is_entry_id(id: &str) -> bool {
    match id.strip_prefix(REMOTE_COMMENT_ID) {
        Some(comment) => {
            (1..=100).contains(&comment.len())
                && comment
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-=".contains(&byte))
        }
        None => uuid::Uuid::parse_str(id).is_ok(),
    }
}

fn act_ids(act: &BoardDiscussionAct) -> Vec<&str> {
    match act {
        BoardDiscussionAct::AskQuestion => vec![],
        BoardDiscussionAct::CloseQuestion { question_id, .. } => vec![question_id],
        BoardDiscussionAct::OpenDisagreement { finding_ids } => {
            finding_ids.iter().map(String::as_str).collect()
        }
        BoardDiscussionAct::AddEvidence {
            disagreement_id, ..
        }
        | BoardDiscussionAct::CloseDisagreement {
            disagreement_id, ..
        } => vec![disagreement_id],
    }
}

fn conclusion_id(act: &BoardConclusionAct) -> Option<&str> {
    match act {
        BoardConclusionAct::Propose { replaces, .. } => replaces.as_deref(),
        BoardConclusionAct::Check { conclusion_id, .. } => Some(conclusion_id),
    }
}

fn mask_conclusion(act: BoardConclusionAct, mask: &impl Fn(&str) -> String) -> BoardConclusionAct {
    let all = |values: Vec<String>| values.iter().map(|value| mask(value)).collect();
    match act {
        BoardConclusionAct::Propose {
            evidence,
            open_points,
            replaces,
        } => BoardConclusionAct::Propose {
            evidence: all(evidence),
            open_points: all(open_points),
            replaces,
        },
        BoardConclusionAct::Check {
            conclusion_id,
            result,
            evidence,
        } => BoardConclusionAct::Check {
            conclusion_id,
            result,
            evidence: all(evidence),
        },
    }
}

fn mask_act(act: BoardDiscussionAct, mask: &impl Fn(&str) -> String) -> BoardDiscussionAct {
    let all = |values: Vec<String>| values.iter().map(|value| mask(value)).collect();
    match act {
        BoardDiscussionAct::CloseQuestion {
            question_id,
            ending,
            evidence,
        } => BoardDiscussionAct::CloseQuestion {
            question_id,
            ending,
            evidence: all(evidence),
        },
        BoardDiscussionAct::AddEvidence {
            disagreement_id,
            evidence,
        } => BoardDiscussionAct::AddEvidence {
            disagreement_id,
            evidence: all(evidence),
        },
        BoardDiscussionAct::CloseDisagreement {
            disagreement_id,
            ending,
            evidence,
        } => BoardDiscussionAct::CloseDisagreement {
            disagreement_id,
            ending,
            evidence: all(evidence),
        },
        act @ (BoardDiscussionAct::AskQuestion | BoardDiscussionAct::OpenDisagreement { .. }) => {
            act
        }
    }
}

/// Read one comment of a repository-trusted author. `topic` and `parent` place
/// a comment a person wrote on GitHub; a gwt post carries its own.
pub fn decode(
    comment: &DiscussionComment,
    topic: TopicKey,
    parent: Option<&str>,
    received_at: UtcTimestamp,
) -> Option<BoardEntry> {
    let text = comment.body.replace("\r\n", "\n");
    let Some(rest) = text.trim_start().strip_prefix(POST) else {
        return person_wrote(comment, &text, topic, parent, received_at);
    };
    let (meta, rest) = rest.split_once(END)?;
    let meta: Meta = serde_json::from_str(meta).ok()?;
    let (_, body) = rest.split_once(BODY)?;
    let body = body.trim().replace("@\u{200b}", "@");
    let allowed = meta.kind.is_remote_shareable() || meta.closed_question.is_some();
    if !allowed || meta.id.trim().is_empty() || body.is_empty() {
        return None;
    }
    let mut entry = BoardEntry::new(
        meta.author_kind,
        meta.author,
        meta.kind,
        body,
        meta.state,
        meta.parent,
        meta.topics,
        meta.owners,
    );
    entry.id = meta.id;
    // A sender's fast clock must not pin its post to the end of the Board.
    entry.created_at = meta.created_at.min(comment.created_at);
    // Readers catch up by update time, so a late arrival must look new.
    entry.updated_at = received_at;
    entry.resolves_entry_ids = meta.resolves;
    entry.title = meta.title;
    entry.title_summary = meta.title_summary;
    entry.origin_agent_id = meta.agent;
    entry.origin_agent_name = meta.agent_name;
    entry.origin_branch = meta.branch;
    entry.target_owners = meta.targets;
    entry.mentions = meta
        .mentions
        .into_iter()
        .filter(|mention| mention.target_kind != BoardMentionTargetKind::Session)
        .collect();
    entry.audience = meta.audience;
    entry.discussion = meta.discussion;
    entry.conclusion = meta.conclusion;
    entry.person_question = meta.person_question;
    let introduces = entry.person_question.as_ref();
    let introduces = introduces.and_then(|part| part.introduces.as_ref());
    // Under the name of its author, but perhaps in the words of another. To
    // take a computer back is safe in anybody's words, but an app never speaks
    // for a person.
    if introduces.is_some_and(|it| !(comment.by_person && (comment.as_written || it.gone))) {
        return None;
    }
    Some(entry)
}

fn person_wrote(
    comment: &DiscussionComment,
    text: &str,
    topic: TopicKey,
    parent: Option<&str>,
    received_at: UtcTimestamp,
) -> Option<BoardEntry> {
    let body = text.trim();
    if body.is_empty() || body.len() > MAX_BODY_BYTES {
        return None;
    }
    let owners = match topic {
        TopicKey::Issue(number) => vec![number.to_string()],
        TopicKey::Project => vec![],
    };
    let mut entry = BoardEntry::new(
        AuthorKind::User,
        &comment.author,
        BoardEntryKind::Decision,
        body,
        None,
        parent.map(str::to_string),
        vec![],
        owners,
    );
    entry.id = format!("{REMOTE_COMMENT_ID}{}", comment.id);
    entry.created_at = comment.created_at;
    entry.updated_at = received_at;
    Some(entry)
}

/// Whether a person wrote the entry `id` on GitHub.
pub(super) fn is_a_comment(id: &str) -> bool {
    id.starts_with(REMOTE_COMMENT_ID)
}

/// JSON that can sit inside an HTML comment: no `>` to end it early.
fn hidden_json(value: &impl Serialize) -> String {
    serde_json::to_string(value)
        .expect("Board metadata serializes")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A heading must neither open a comment nor notify an account.
fn heading(text: &str) -> String {
    quiet_mentions(&one_line(text).replace('<', "‹").replace('`', "'"))
}

/// An agent writing `@name` means a teammate or a package, not a GitHub
/// account. Outside code a zero-width space keeps GitHub from notifying one;
/// inside code GitHub ignores it and the text must stay copyable.
fn quiet_mentions(text: &str) -> String {
    static MENTION: OnceLock<regex::Regex> = OnceLock::new();
    let mention = MENTION
        .get_or_init(|| regex::Regex::new(r"(^|[^\w/@.])@(\w)").expect("GitHub account mention"));
    let mut fenced = false;
    let mut quiet = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        if line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~") {
            fenced = !fenced;
            quiet.push_str(line);
        } else if fenced {
            quiet.push_str(line);
        } else {
            for (index, part) in line.split('`').enumerate() {
                if index > 0 {
                    quiet.push('`');
                }
                if index % 2 == 0 {
                    quiet.push_str(&mention.replace_all(part, "${1}@\u{200b}${2}"));
                } else {
                    quiet.push_str(part);
                }
            }
        }
    }
    quiet
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::coordination::QuestionEnding;

    fn entry(kind: BoardEntryKind, body: &str) -> BoardEntry {
        BoardEntry::new(
            AuthorKind::Agent,
            "codex",
            kind,
            body,
            None,
            None,
            vec![],
            vec!["8151".into()],
        )
    }

    fn comment(body: String) -> DiscussionComment {
        DiscussionComment {
            id: "C_1".into(),
            body,
            author: "owner".into(),
            created_at: UtcTimestamp::now(),
            as_written: true,
            by_person: true,
        }
    }

    fn read(body: String) -> Option<BoardEntry> {
        decode(&comment(body), TopicKey::Project, None, UtcTimestamp::now())
    }

    #[test]
    fn a_post_survives_the_round_trip_and_leaves_machine_details_behind() {
        let root = Path::new("/Users/someone/app");
        let mut post = entry(
            BoardEntryKind::Decision,
            "Ends early --> <!-- gwt-board-body --> `@types/node` and @someone\n```\n@keep\n```",
        );
        post.title = Some("A <!-- title --> @owner".into());
        post.parent_id = Some(format!("{REMOTE_COMMENT_ID}DC_kwDOAb-1_x"));
        let checked = uuid::Uuid::new_v4().to_string();
        post.conclusion = Some(BoardConclusionAct::Check {
            conclusion_id: checked.clone(),
            result: gwt_core::coordination::ConclusionCheck::Agrees,
            evidence: vec!["/Users/someone/app/a.rs".into()],
        });
        post.resolves_entry_ids = vec![uuid::Uuid::new_v4().to_string()];
        post.origin_session_id = Some("session-secret".into());
        post.origin_branch = Some("feat/x".into());
        // An earlier gwt recorded a name; it stays on this computer.
        post.origin_agent_name = Some("ミオ".into());
        post.mentions = vec![
            BoardMention::new(BoardMentionTargetKind::Session, "session-secret"),
            BoardMention::new(BoardMentionTargetKind::Branch, "feat/x"),
        ];
        let sent = encode(&post, None, root).unwrap();
        assert!(!sent.contains("session-secret"));
        assert!(!sent.contains("session-"), "{sent}");
        assert!(!sent.contains("ミオ"), "{sent}");
        assert!(sent.contains("** · decision\n"), "{sent}");
        assert!(sent.contains("`@types/node` and @\u{200b}someone"));
        assert!(sent.contains("\n@keep\n"));
        assert!(sent.contains("### A ‹!-- title --> @\u{200b}owner"));

        let back = read(sent.replace('\n', "\r\n")).unwrap();
        assert_eq!(back.id, post.id);
        assert_eq!(back.body, post.body);
        assert_eq!(back.title, post.title);
        assert_eq!(back.parent_id, post.parent_id);
        assert_eq!(back.resolves_entry_ids, post.resolves_entry_ids);
        assert_eq!(back.related_owners, post.related_owners);
        assert_eq!(back.origin_session_id, None);
        assert_eq!(back.mentions.len(), 1);
        let Some(BoardConclusionAct::Check {
            conclusion_id,
            evidence,
            ..
        }) = back.conclusion
        else {
            panic!("the check of a conclusion travels with its post");
        };
        assert_eq!(conclusion_id, checked);
        assert!(!evidence.concat().contains("someone"), "{evidence:?}");
    }

    #[test]
    fn copied_writer_stamps_require_a_matching_pair_and_a_readable_post() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let marker = r#"<!-- gwt-agent-work {"provider":"Codex","session_id":"12345678-long","phase":"write"} -->"#;
        let label = "— Codex · session 12345678";
        let encode_body = |body: &str| encode(&entry(BoardEntryKind::Decision, body), None, root.path());
        let quoted = format!("Intro\r\n> {marker}\r\n> {label}\r\nEnd");
        assert!(encode_body(&quoted).unwrap().ends_with("Intro\r\nEnd"));
        for body in [
            format!("{marker}\n{label}"),
            format!("Intro\n{marker}\nUnrelated prose"),
            format!("Intro\n{label}"),
            format!("Intro {marker}\n{label}"),
            format!("Intro 12345678\n{marker}\n{label}"),
        ] {
            assert_eq!(encode_body(&body).unwrap_err(), "unsafe_writer_stamp");
        }
    }

    #[test]
    fn a_copied_signature_cannot_leave_in_the_hidden_title_or_inline() {
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path());
        let mut post = entry(BoardEntryKind::Decision, "See the trace");
        post.title_summary = Some(r#"<!-- gwt-agent-work {"session_id":"12345678-private"} -->"#.into());
        assert_eq!(encode(&post, None, root.path()).unwrap_err(), "unsafe_writer_stamp");
        post.title_summary = None;
        post.body = "Previous: — PM (orchid-pc) · session cec416d2".into();
        assert_eq!(encode(&post, None, root.path()).unwrap_err(), "unsafe_writer_stamp");
    }

    #[test]
    fn nothing_private_leaves_in_the_text_or_in_the_hidden_line() {
        let token = format!("ghp_{}", "b2".repeat(18));
        let mut post = entry(
            BoardEntryKind::Handoff,
            &format!("{token} me@example.com /Users/someone/app/src/a.rs /home/someone/x"),
        );
        post.title = Some(format!("uses {token}"));
        post.title_summary = Some("mail me@example.com".into());
        post.state = Some("API_PASS=hunter2".into());
        post.author = "me@example.com".into();
        post.discussion = Some(BoardDiscussionAct::CloseQuestion {
            question_id: uuid::Uuid::new_v4().to_string(),
            ending: QuestionEnding::Resolved,
            evidence: vec!["/home/someone/proof.txt".into()],
        });
        let sent = encode(&post, None, Path::new("/Users/someone/app")).unwrap();
        for private in [token.as_str(), "example.com", "someone", "hunter2"] {
            assert!(!sent.contains(private), "{private} in {sent}");
        }
        assert!(sent.contains("src/a.rs"));
        assert!(sent.contains("close_question"));
    }

    /// An agent types these itself, so whatever it types there must be an id.
    #[test]
    fn a_reference_that_is_not_an_id_stays_here() {
        let root = Path::new("/Users/someone/app");
        let token = format!("ghp_{}", "b2".repeat(18));
        let real = uuid::Uuid::new_v4().to_string();
        let typed = [
            token.clone(),
            format!("{REMOTE_COMMENT_ID}{token}"),
            format!("{REMOTE_COMMENT_ID}hunter2 secret"),
            REMOTE_COMMENT_ID.to_string(),
            "/Users/someone/app/hunter2".into(),
            "me@example.com".into(),
            format!("{real} hunter2"),
        ];
        let private = [token.as_str(), "hunter2", "someone", "example.com"];
        for id in &typed {
            let mut post = entry(BoardEntryKind::Decision, "fine");
            post.parent_id = Some(id.clone());
            post.resolves_entry_ids = vec![id.clone(), real.clone()];
            for act in [
                BoardDiscussionAct::CloseQuestion {
                    question_id: id.clone(),
                    ending: QuestionEnding::Resolved,
                    evidence: vec![],
                },
                BoardDiscussionAct::OpenDisagreement {
                    finding_ids: [real.clone(), id.clone()],
                },
                BoardDiscussionAct::AddEvidence {
                    disagreement_id: id.clone(),
                    evidence: vec![],
                },
            ] {
                post.discussion = Some(act);
                let sent = encode(&post, None, root).unwrap();
                for word in private {
                    assert!(!sent.contains(word), "{word} in {sent}");
                }
                let back = read(sent).unwrap();
                assert_eq!(back.parent_id, None);
                assert_eq!(back.resolves_entry_ids, std::slice::from_ref(&real));
                assert_eq!(back.discussion, None);
            }
            assert!(encode(&post, Some(id), root).is_err());
            post.person_question = Some(PersonQuestion {
                question_id: id.clone(),
                to: None,
                introduces: None,
            });
            assert!(encode(&post, None, root).is_err());
            post.person_question = Some(PersonQuestion {
                question_id: real.clone(),
                to: Some(token.clone()),
                introduces: None,
            });
            assert!(!encode(&post, None, root).unwrap().contains(&token));
        }
    }

    #[test]
    fn an_introduction_counts_only_as_it_was_written() {
        let introduces = |gone| Introduction {
            version: Introduction::VERSION,
            repository: "R_7".into(),
            account: "owner".into(),
            computer: "ab".repeat(32),
            name: "laptop".into(),
            gone,
        };
        let read = |gone, as_written, by_person| {
            let mut post = entry(BoardEntryKind::Status, "owner can talk directly");
            post.person_question = Some(PersonQuestion {
                question_id: uuid::Uuid::new_v4().to_string(),
                to: None,
                introduces: Some(introduces(gone)),
            });
            let question = post.person_question.as_ref().unwrap().question_id.clone();
            let body = encode(&post, Some(&question), Path::new("/r")).unwrap();
            let comment = DiscussionComment {
                as_written,
                by_person,
                ..comment(body)
            };
            let read = decode(&comment, TopicKey::Project, None, UtcTimestamp::now())?;
            read.person_question.unwrap().introduces
        };
        assert_eq!(read(false, true, true), Some(introduces(false)));
        assert_eq!(read(false, false, true), None);
        assert_eq!(read(true, false, true), Some(introduces(true)));
        for gone in [false, true] {
            assert_eq!(read(gone, true, false), None, "an app wrote it");
        }
    }

    #[test]
    fn only_the_fixed_kinds_and_closed_questions_are_read() {
        let root = Path::new("/r");
        let status = entry(BoardEntryKind::Status, "local only");
        assert!(read(encode(&status, None, root).unwrap()).is_none());
        let answer = encode(&status, Some(&uuid::Uuid::new_v4().to_string()), root).unwrap();
        assert!(answer.contains("· answer"));
        assert_eq!(read(answer).unwrap().kind, BoardEntryKind::Status);
        assert!(read(format!("{POST}{{broken{END}\n{BODY}\nx")).is_none());
        assert!(encode(
            &entry(BoardEntryKind::Decision, &"x".repeat(MAX_BODY_BYTES)),
            None,
            root
        )
        .is_err());
    }

    #[test]
    fn a_comment_written_on_github_becomes_a_stable_reply() {
        let read = |body: &str| {
            decode(
                &comment(body.into()),
                TopicKey::Issue(7),
                Some("parent"),
                UtcTimestamp::now(),
            )
        };
        let entry = read(" Looks good \n").unwrap();
        assert_eq!(entry.id, "github-discussion-comment:C_1");
        assert_eq!(entry.author, "owner");
        assert_eq!(entry.author_kind, AuthorKind::User);
        assert_eq!(entry.body, "Looks good");
        assert_eq!(entry.parent_id.as_deref(), Some("parent"));
        assert_eq!(entry.related_owners, ["7"]);
        assert!(read("  ").is_none());
    }

    #[test]
    fn topics_are_found_by_their_marker_not_their_title() {
        for key in [TopicKey::Issue(8151), TopicKey::Project] {
            assert_eq!(read_topic(&topic_body(key)), Some(key));
        }
        assert_eq!(read_topic("#8151 a person's topic"), None);
        assert_eq!(TopicKey::of(&["#12".into()]), TopicKey::Issue(12));
        assert_eq!(TopicKey::of(&["SPEC-12".into()]), TopicKey::Issue(12));
        assert_eq!(
            TopicKey::of(&["team".into(), "9".into()]),
            TopicKey::Issue(9)
        );
        assert_eq!(TopicKey::of(&["team".into()]), TopicKey::Project);
        let title = topic_title(
            TopicKey::Issue(8151),
            Some("[Board]\n of /Users/me/app"),
            Path::new("/r"),
        );
        assert_eq!(title, "#8151 [Board] of [REDACTED PATH]");
    }
}
