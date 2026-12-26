//! Open questions and standing disagreements between the agents of one Issue.
//!
//! The Board stays append-only: a question is closed, and a disagreement is
//! opened and settled, by a later post that names it
//! (multi-agent-discussion-mode FR-017, FR-024, FR-027, FR-044).
//! [`BoardDiscussionStore`] is a pure fold of those posts, so a lost index is
//! rebuilt from the event log. Only posts written with an explicit
//! [`BoardDiscussionAct`] take part: questions from before the act existed have
//! no recorded ending and would otherwise stay open forever.

use serde::{Deserialize, Serialize};

use super::{AuthorKind, BoardEntry, BoardEntryKind};
use crate::timestamp::UtcTimestamp;

pub const DISCUSSION_INDEX_FILE_NAME: &str = "discussion-index.json";
pub const DISCUSSION_STORE_VERSION: u32 = 1;

/// Exchanges without new evidence after which a disagreement goes to the
/// decision maker (FR-027).
pub const STALLED_ROUND_TRIPS: usize = 2;

/// Posts of agents one question to another person takes before a person has to
/// say something (team-work-on-github FR-020).
pub const PERSON_QUESTION_REPLIES: usize = 6;

/// Which question to another person a post belongs to, and on the question
/// itself, whom it is put to.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PersonQuestion {
    pub question_id: String,
    /// The GitHub account, on the question only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

/// How a question ended (FR-044).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QuestionEnding {
    /// The participants answered it themselves.
    Resolved,
    /// It went to the decision maker.
    Escalated,
    Withdrawn,
}

/// How a disagreement ended (FR-017).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DisagreementEnding {
    /// One side corrected its finding.
    Corrected,
    /// Further evidence settled it.
    Settled,
    Withdrawn,
    /// It went to the decision maker.
    Escalated,
}

/// What a post does to the discussion of its Issue.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BoardDiscussionAct {
    AskQuestion,
    CloseQuestion {
        question_id: String,
        ending: QuestionEnding,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        evidence: Vec<String>,
    },
    OpenDisagreement {
        /// The two findings that cannot both hold.
        finding_ids: [String; 2],
    },
    /// Evidence that was not on the record yet; restarts the stall count.
    AddEvidence {
        disagreement_id: String,
        evidence: Vec<String>,
    },
    CloseDisagreement {
        disagreement_id: String,
        ending: DisagreementEnding,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        evidence: Vec<String>,
    },
}

impl BoardDiscussionAct {
    /// Trim references and refuse an act that could not be audited later.
    pub fn normalized(self) -> std::result::Result<Self, String> {
        let id = |value: String, name: &str| {
            let value = value.trim().to_string();
            if value.is_empty() {
                Err(format!("discussion.{name} must not be empty"))
            } else {
                Ok(value)
            }
        };
        let references = |values: Vec<String>| super::sanitize_board_terms(&values);
        Ok(match self {
            Self::AskQuestion => Self::AskQuestion,
            Self::CloseQuestion {
                question_id,
                ending,
                evidence,
            } => {
                let evidence = references(evidence);
                if ending == QuestionEnding::Resolved && evidence.is_empty() {
                    return Err("closing a question as resolved needs discussion.evidence".into());
                }
                Self::CloseQuestion {
                    question_id: id(question_id, "question_id")?,
                    ending,
                    evidence,
                }
            }
            Self::OpenDisagreement { finding_ids } => {
                let [left, right] = finding_ids;
                let (left, right) = (id(left, "finding_ids")?, id(right, "finding_ids")?);
                if left == right {
                    return Err("a disagreement needs two different findings".into());
                }
                Self::OpenDisagreement {
                    finding_ids: [left, right],
                }
            }
            Self::AddEvidence {
                disagreement_id,
                evidence,
            } => {
                let evidence = references(evidence);
                if evidence.is_empty() {
                    return Err("discussion.evidence must not be empty".into());
                }
                Self::AddEvidence {
                    disagreement_id: id(disagreement_id, "disagreement_id")?,
                    evidence,
                }
            }
            Self::CloseDisagreement {
                disagreement_id,
                ending,
                evidence,
            } => {
                let evidence = references(evidence);
                if matches!(
                    ending,
                    DisagreementEnding::Corrected | DisagreementEnding::Settled
                ) && evidence.is_empty()
                {
                    return Err("settling a disagreement needs discussion.evidence".into());
                }
                Self::CloseDisagreement {
                    disagreement_id: id(disagreement_id, "disagreement_id")?,
                    ending,
                    evidence,
                }
            }
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Closing<E> {
    pub entry_id: String,
    pub author: String,
    pub at: UtcTimestamp,
    pub ending: E,
    pub evidence: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BoardQuestion {
    pub entry_id: String,
    pub author: String,
    pub owners: Vec<String>,
    pub asked_at: UtcTimestamp,
    #[serde(default)]
    pub closing: Option<Closing<QuestionEnding>>,
    /// Set when the question is put to another person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<PersonThread>,
}

/// A question to another person and what was said about it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PersonThread {
    pub to: String,
    /// Posts after the question, in the order they arrived.
    pub replies: Vec<String>,
    /// Posts of agents since a person last wrote in the thread.
    pub agent_replies: usize,
}

impl PersonThread {
    pub fn replies_left(&self) -> usize {
        PERSON_QUESTION_REPLIES.saturating_sub(self.agent_replies)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BoardDisagreement {
    pub entry_id: String,
    pub finding_ids: [String; 2],
    pub owners: Vec<String>,
    pub opened_at: UtcTimestamp,
    /// Turns since evidence last arrived; one turn is an unbroken run of posts
    /// by one author.
    #[serde(default)]
    pub turns_without_evidence: usize,
    #[serde(default)]
    last_author: Option<String>,
    /// Replies already on this thread, so a reply to a reply still counts.
    #[serde(default)]
    thread: Vec<String>,
    #[serde(default)]
    pub closing: Option<Closing<DisagreementEnding>>,
}

impl BoardDisagreement {
    /// Two round trips without new evidence (FR-027).
    pub fn is_stalled(&self) -> bool {
        self.closing.is_none() && self.turns_without_evidence >= STALLED_ROUND_TRIPS * 2
    }

    fn turn(&mut self, entry: &BoardEntry) {
        let speaker = speaker(entry);
        if self.last_author.as_deref() != Some(speaker) {
            self.last_author = Some(speaker.to_string());
            self.turns_without_evidence += 1;
        }
        self.thread.push(entry.id.clone());
    }
}

/// Two sessions of one tool share a display name, so prefer the Session.
fn speaker(entry: &BoardEntry) -> &str {
    entry.origin_session_id.as_deref().unwrap_or(&entry.author)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BoardDiscussionStore {
    pub version: u32,
    #[serde(default)]
    pub questions: Vec<BoardQuestion>,
    #[serde(default)]
    pub disagreements: Vec<BoardDisagreement>,
}

impl Default for BoardDiscussionStore {
    fn default() -> Self {
        Self {
            version: DISCUSSION_STORE_VERSION,
            questions: Vec::new(),
            disagreements: Vec::new(),
        }
    }
}

impl BoardDiscussionStore {
    pub fn from_entries<'a>(entries: impl IntoIterator<Item = &'a BoardEntry>) -> Self {
        let mut store = Self::default();
        for entry in entries {
            store.apply_entry(entry);
        }
        store
    }

    /// Whether folding `entry` could change the store at all. Lets an ordinary
    /// post skip the index file entirely.
    pub fn concerns(entry: &BoardEntry) -> bool {
        entry.discussion.is_some() || entry.parent_id.is_some()
    }

    /// Fold one entry; `true` when the store changed.
    pub fn apply_entry(&mut self, entry: &BoardEntry) -> bool {
        match &entry.discussion {
            None => self.reply(entry),
            Some(BoardDiscussionAct::AskQuestion) => {
                if entry.kind != BoardEntryKind::Question
                    || self.questions.iter().any(|q| q.entry_id == entry.id)
                {
                    return false;
                }
                self.questions.push(BoardQuestion {
                    entry_id: entry.id.clone(),
                    author: entry.author.clone(),
                    owners: entry.related_owners.clone(),
                    asked_at: entry.created_at,
                    closing: None,
                    person: entry
                        .person_question
                        .as_ref()
                        .and_then(|question| question.to.clone())
                        .map(|to| PersonThread {
                            to,
                            replies: Vec::new(),
                            agent_replies: 0,
                        }),
                });
                true
            }
            Some(BoardDiscussionAct::CloseQuestion {
                question_id,
                ending,
                evidence,
            }) => {
                // The first ending stands: findings are never rewritten.
                let Some(question) = self
                    .questions
                    .iter_mut()
                    .find(|q| &q.entry_id == question_id && q.closing.is_none())
                else {
                    return false;
                };
                question.closing = Some(closing(entry, *ending, evidence));
                true
            }
            Some(BoardDiscussionAct::OpenDisagreement { finding_ids }) => {
                if self.disagreements.iter().any(|d| d.entry_id == entry.id) {
                    return false;
                }
                self.disagreements.push(BoardDisagreement {
                    entry_id: entry.id.clone(),
                    finding_ids: finding_ids.clone(),
                    owners: entry.related_owners.clone(),
                    opened_at: entry.created_at,
                    turns_without_evidence: 0,
                    last_author: None,
                    thread: Vec::new(),
                    closing: None,
                });
                true
            }
            Some(BoardDiscussionAct::AddEvidence {
                disagreement_id, ..
            }) => {
                let Some(open) = self.open_disagreement(disagreement_id) else {
                    return false;
                };
                open.turns_without_evidence = 0;
                open.last_author = None;
                open.thread.push(entry.id.clone());
                true
            }
            Some(BoardDiscussionAct::CloseDisagreement {
                disagreement_id,
                ending,
                evidence,
            }) => {
                let Some(open) = self.open_disagreement(disagreement_id) else {
                    return false;
                };
                open.closing = Some(closing(entry, *ending, evidence));
                true
            }
        }
    }

    /// Count a post of a question to another person. Posts of this machine's
    /// other agents stay out: only what the other person can read counts.
    fn person_reply(&mut self, entry: &BoardEntry) -> bool {
        let person = entry.author_kind == AuthorKind::User;
        let Some(thread) = self
            .questions
            .iter_mut()
            .filter(|question| question.closing.is_none())
            .find_map(|question| {
                let id = &question.entry_id;
                let thread = question.person.as_mut()?;
                let named = entry
                    .person_question
                    .as_ref()
                    .is_some_and(|it| &it.question_id == id);
                let under = person
                    && entry
                        .parent_id
                        .as_ref()
                        .is_some_and(|parent| parent == id || thread.replies.contains(parent));
                (named || under).then_some(thread)
            })
        else {
            return false;
        };
        if thread.replies.contains(&entry.id) {
            return false;
        }
        thread.replies.push(entry.id.clone());
        thread.agent_replies = if person { 0 } else { thread.agent_replies + 1 };
        true
    }

    fn reply(&mut self, entry: &BoardEntry) -> bool {
        if self.person_reply(entry) {
            return true;
        }
        let Some(parent) = &entry.parent_id else {
            return false;
        };
        let Some(open) = self
            .disagreements
            .iter_mut()
            .find(|d| d.closing.is_none() && (&d.entry_id == parent || d.thread.contains(parent)))
        else {
            return false;
        };
        if open.thread.contains(&entry.id) {
            return false;
        }
        open.turn(entry);
        true
    }

    fn open_disagreement(&mut self, id: &str) -> Option<&mut BoardDisagreement> {
        self.disagreements
            .iter_mut()
            .find(|d| d.entry_id == id && d.closing.is_none())
    }

    pub fn question(&self, id: &str) -> Option<&BoardQuestion> {
        self.questions.iter().find(|q| q.entry_id == id)
    }

    pub fn open_questions(&self) -> impl Iterator<Item = &BoardQuestion> {
        self.questions.iter().filter(|q| q.closing.is_none())
    }

    /// Every question put to another person, closed ones included.
    pub fn person_questions(&self) -> impl Iterator<Item = &BoardQuestion> {
        self.questions.iter().filter(|q| q.person.is_some())
    }

    pub fn open_disagreements(&self) -> impl Iterator<Item = &BoardDisagreement> {
        self.disagreements.iter().filter(|d| d.closing.is_none())
    }

    /// Check an act against the record before it is posted, so a typo is an
    /// error for its author instead of a post that silently closes nothing.
    pub fn check(&self, act: &BoardDiscussionAct) -> std::result::Result<(), String> {
        match act {
            BoardDiscussionAct::AskQuestion | BoardDiscussionAct::OpenDisagreement { .. } => Ok(()),
            BoardDiscussionAct::CloseQuestion { question_id, .. } => {
                match self.question(question_id) {
                    None => Err(format!("no question {question_id} on the Board")),
                    Some(q) if q.closing.is_some() => {
                        Err(format!("question {question_id} is already closed"))
                    }
                    Some(_) => Ok(()),
                }
            }
            BoardDiscussionAct::AddEvidence {
                disagreement_id, ..
            }
            | BoardDiscussionAct::CloseDisagreement {
                disagreement_id, ..
            } => {
                if self
                    .open_disagreements()
                    .any(|d| &d.entry_id == disagreement_id)
                {
                    Ok(())
                } else {
                    Err(format!("no open disagreement {disagreement_id}"))
                }
            }
        }
    }

    /// Drop endings older than `cutoff`. Open items are kept at any age.
    pub fn prune_closed_before(&mut self, cutoff: UtcTimestamp) -> bool {
        let before = self.questions.len() + self.disagreements.len();
        self.questions
            .retain(|q| q.closing.as_ref().is_none_or(|c| c.at >= cutoff));
        self.disagreements
            .retain(|d| d.closing.as_ref().is_none_or(|c| c.at >= cutoff));
        before != self.questions.len() + self.disagreements.len()
    }
}

fn closing<E>(entry: &BoardEntry, ending: E, evidence: &[String]) -> Closing<E> {
    Closing {
        entry_id: entry.id.clone(),
        author: entry.author.clone(),
        at: entry.created_at,
        ending,
        evidence: evidence.to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(author: &str, kind: BoardEntryKind, act: Option<BoardDiscussionAct>) -> BoardEntry {
        let mut entry = BoardEntry::new(
            AuthorKind::Agent,
            author,
            kind,
            "body",
            None,
            None,
            vec![],
            vec!["8151".into()],
        );
        entry.discussion = act;
        entry
    }

    fn reply(author: &str, parent: &BoardEntry) -> BoardEntry {
        let mut entry = entry(author, BoardEntryKind::Impact, None);
        entry.parent_id = Some(parent.id.clone());
        entry
    }

    #[test]
    fn question_leaves_the_open_list_with_its_ending_and_evidence() {
        let ask = entry(
            "a",
            BoardEntryKind::Question,
            Some(BoardDiscussionAct::AskQuestion),
        );
        let close = |ending| {
            entry(
                "b",
                BoardEntryKind::Status,
                Some(BoardDiscussionAct::CloseQuestion {
                    question_id: ask.id.clone(),
                    ending,
                    evidence: vec!["crates/a.rs:10".into()],
                }),
            )
        };
        let first = close(QuestionEnding::Escalated);
        let second = close(QuestionEnding::Withdrawn);
        let old_question = entry("a", BoardEntryKind::Question, None);
        let mut store = BoardDiscussionStore::from_entries([&old_question, &ask]);
        assert_eq!(store.open_questions().count(), 1);
        let act = first.discussion.clone().unwrap();
        store.check(&act).unwrap();
        assert!(store.apply_entry(&first));
        assert!(!store.apply_entry(&second), "the first ending stands");
        assert!(store.check(&act).unwrap_err().contains("already closed"));
        assert_eq!(store.open_questions().count(), 0);
        let ending = store.question(&ask.id).unwrap().closing.as_ref().unwrap();
        assert_eq!(ending.ending, QuestionEnding::Escalated);
        assert_eq!(ending.evidence, ["crates/a.rs:10"]);
        assert_eq!(
            store,
            BoardDiscussionStore::from_entries([&old_question, &ask, &first, &second])
        );
    }

    #[test]
    fn a_question_to_a_person_counts_the_agents_until_a_person_writes() {
        let mut ask = entry(
            "a",
            BoardEntryKind::Question,
            Some(BoardDiscussionAct::AskQuestion),
        );
        ask.person_question = Some(PersonQuestion {
            question_id: ask.id.clone(),
            to: Some("sota".into()),
        });
        let answer = |author_kind| {
            let mut answer = reply("b", &ask);
            answer.author_kind = author_kind;
            if answer.author_kind == AuthorKind::Agent {
                answer.person_question = Some(PersonQuestion {
                    question_id: ask.id.clone(),
                    to: None,
                });
            }
            answer
        };
        let mut store = BoardDiscussionStore::from_entries([&ask]);
        let left = |store: &BoardDiscussionStore| {
            let thread = store.questions[0].person.as_ref().unwrap();
            (thread.replies.len(), thread.replies_left())
        };
        for count in 1..=PERSON_QUESTION_REPLIES {
            let post = answer(AuthorKind::Agent);
            assert!(store.apply_entry(&post));
            assert!(!store.apply_entry(&post), "one post counts once");
            assert_eq!(left(&store), (count, PERSON_QUESTION_REPLIES - count));
        }
        // What this machine's agents say among themselves is not in the thread.
        assert!(!store.apply_entry(&reply("c", &ask)));
        let comment = answer(AuthorKind::User);
        assert!(store.apply_entry(&comment));
        assert_eq!(left(&store), (7, PERSON_QUESTION_REPLIES));
        let mut under = reply("person", &comment);
        under.author_kind = AuthorKind::User;
        assert!(store.apply_entry(&under));
    }

    #[test]
    fn disagreement_stalls_after_two_round_trips_and_new_evidence_restarts_it() {
        let open = entry(
            "a",
            BoardEntryKind::Impact,
            Some(BoardDiscussionAct::OpenDisagreement {
                finding_ids: ["left".into(), "right".into()],
            }),
        );
        let mut store = BoardDiscussionStore::from_entries([&open]);
        let turns = |store: &mut BoardDiscussionStore, authors: &[&str]| {
            let mut parent = open.clone();
            for author in authors {
                // Replies chain on one another; depth must not hide a turn.
                parent = reply(author, &parent);
                store.apply_entry(&parent);
            }
        };
        turns(&mut store, &["a", "a", "b", "a"]);
        assert!(
            !store.disagreements[0].is_stalled(),
            "one author twice is one turn"
        );
        turns(&mut store, &["b"]);
        assert!(store.disagreements[0].is_stalled());

        store.apply_entry(&entry(
            "b",
            BoardEntryKind::Impact,
            Some(BoardDiscussionAct::AddEvidence {
                disagreement_id: open.id.clone(),
                evidence: vec!["run 55".into()],
            }),
        ));
        assert!(!store.disagreements[0].is_stalled());

        store.apply_entry(&entry(
            "a",
            BoardEntryKind::Impact,
            Some(BoardDiscussionAct::CloseDisagreement {
                disagreement_id: open.id.clone(),
                ending: DisagreementEnding::Corrected,
                evidence: vec!["run 55".into()],
            }),
        ));
        assert_eq!(store.open_disagreements().count(), 0);
        turns(&mut store, &["a", "b", "a", "b"]);
        assert!(!store.disagreements[0].is_stalled(), "closed items rest");
    }

    #[test]
    fn acts_that_could_not_be_audited_are_refused() {
        let refused = [
            BoardDiscussionAct::CloseQuestion {
                question_id: "q".into(),
                ending: QuestionEnding::Resolved,
                evidence: vec![" ".into()],
            },
            BoardDiscussionAct::CloseQuestion {
                question_id: " ".into(),
                ending: QuestionEnding::Withdrawn,
                evidence: vec![],
            },
            BoardDiscussionAct::OpenDisagreement {
                finding_ids: ["x".into(), " x ".into()],
            },
            BoardDiscussionAct::AddEvidence {
                disagreement_id: "d".into(),
                evidence: vec![],
            },
            BoardDiscussionAct::CloseDisagreement {
                disagreement_id: "d".into(),
                ending: DisagreementEnding::Settled,
                evidence: vec![],
            },
        ];
        for act in refused {
            assert!(act.clone().normalized().is_err(), "{act:?}");
        }
        BoardDiscussionAct::CloseQuestion {
            question_id: "q".into(),
            ending: QuestionEnding::Withdrawn,
            evidence: vec![],
        }
        .normalized()
        .unwrap();
    }

    #[test]
    fn pruning_keeps_open_items_at_any_age() {
        let mut ask = entry(
            "a",
            BoardEntryKind::Question,
            Some(BoardDiscussionAct::AskQuestion),
        );
        ask.created_at = UtcTimestamp::UNIX_EPOCH;
        let mut store = BoardDiscussionStore::from_entries([&ask]);
        assert!(!store.prune_closed_before(UtcTimestamp::now()));
        let mut close = entry(
            "a",
            BoardEntryKind::Status,
            Some(BoardDiscussionAct::CloseQuestion {
                question_id: ask.id.clone(),
                ending: QuestionEnding::Withdrawn,
                evidence: vec![],
            }),
        );
        close.created_at = UtcTimestamp::UNIX_EPOCH;
        store.apply_entry(&close);
        assert!(store.prune_closed_before(UtcTimestamp::now()));
        assert!(store.questions.is_empty());
    }
}
