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

use super::{AuthorKind, BoardEntry, BoardEntryKind, BoardMentionTargetKind};
use crate::timestamp::UtcTimestamp;

pub const DISCUSSION_INDEX_FILE_NAME: &str = "discussion-index.json";
/// 2 added the conclusions; an index of another version is rebuilt.
pub const DISCUSSION_STORE_VERSION: u32 = 2;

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
    /// The post says nothing to the question. It tells the other side with
    /// which computer it could talk without GitHub in between.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub introduces: Option<Introduction>,
}

/// One computer of the person who writes this under their own account.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Introduction {
    pub version: u32,
    /// GitHub's id of the repository.
    pub repository: String,
    pub account: String,
    /// The public key, in hex digits.
    pub computer: String,
    /// Shown to people. Never an identity.
    pub name: String,
    /// The computer is not theirs any more, from now on for ever.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
}

impl Introduction {
    pub const VERSION: u32 = 1;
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

/// What a post does to a conclusion of its Issue (FR-015, FR-019). A field of
/// its own beside [`BoardDiscussionAct`], so a gwt that does not know it still
/// reads the post.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BoardConclusionAct {
    /// The body is the conclusion.
    Propose {
        #[serde(default)]
        evidence: Vec<String>,
        /// What is not known yet, each with who or what settles it (FR-018).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        open_points: Vec<String>,
        /// The conclusion this one takes the place of.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replaces: Option<String>,
    },
    /// Another participant looked at the sources, not at the conclusion.
    Check {
        conclusion_id: String,
        result: ConclusionCheck,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        evidence: Vec<String>,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConclusionCheck {
    Agrees,
    Differs,
    CannotCheck,
}

impl BoardConclusionAct {
    pub fn normalized(self) -> std::result::Result<Self, String> {
        let references = |values: Vec<String>| super::sanitize_board_terms(&values);
        let id = |value: String, name: &str| match value.trim() {
            "" => Err(format!("conclusion.{name} must not be empty")),
            value => Ok(value.to_string()),
        };
        Ok(match self {
            Self::Propose {
                evidence,
                open_points,
                replaces,
            } => {
                let evidence = references(evidence);
                if evidence.is_empty() {
                    return Err("a conclusion needs conclusion.evidence".into());
                }
                Self::Propose {
                    evidence,
                    open_points: references(open_points),
                    replaces: replaces.map(|value| id(value, "replaces")).transpose()?,
                }
            }
            Self::Check {
                conclusion_id,
                result,
                evidence,
            } => {
                let evidence = references(evidence);
                if result != ConclusionCheck::CannotCheck && evidence.is_empty() {
                    return Err(
                        "a check needs conclusion.evidence: what you looked at yourself".into(),
                    );
                }
                Self::Check {
                    conclusion_id: id(conclusion_id, "conclusion_id")?,
                    result,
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

/// An agent whose word an open question or disagreement waits for. A post calls
/// it by mentioning its Session or its branch; a whole tool (`agent:codex`) is
/// nobody in particular and is only notified (agent-seat-and-conversation
/// FR-040).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscussionCall {
    /// `session:<id>` or `branch:<name>`.
    pub agent: String,
    /// The post that called it.
    pub entry_id: String,
    pub by: String,
}

/// Whom `entry` calls, without its own author.
fn calls(entry: &BoardEntry) -> impl Iterator<Item = DiscussionCall> + '_ {
    entry
        .mentions
        .iter()
        .filter(|mention| {
            matches!(
                mention.target_kind,
                BoardMentionTargetKind::Session | BoardMentionTargetKind::Branch
            )
        })
        .map(|mention| mention.typed_key())
        .filter(|agent| !wrote(entry, agent))
        .map(|agent| DiscussionCall {
            agent,
            entry_id: entry.id.clone(),
            by: entry.author.clone(),
        })
}

fn wrote(entry: &BoardEntry, agent: &str) -> bool {
    let is = |kind: &str, value: &Option<String>| {
        value
            .as_deref()
            .is_some_and(|value| agent.strip_prefix(kind) == Some(value))
    };
    is("session:", &entry.origin_session_id) || is("branch:", &entry.origin_branch)
}

/// `entry` answers for its author, and calls whom it mentions.
fn answer_and_call(awaiting: &mut Vec<DiscussionCall>, entry: &BoardEntry) {
    awaiting.retain(|call| !wrote(entry, &call.agent));
    for call in calls(entry) {
        awaiting.retain(|waiting| waiting.agent != call.agent);
        awaiting.push(call);
    }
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
    /// Whose answer it waits for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub awaiting: Vec<DiscussionCall>,
    /// Replies already on this thread, so a reply to a reply still counts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    thread: Vec<String>,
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
pub struct BoardConclusion {
    pub entry_id: String,
    pub author: String,
    /// Who said it; its own check does not count.
    pub speaker: String,
    pub owners: Vec<String>,
    pub at: UtcTimestamp,
    pub evidence: Vec<String>,
    #[serde(default)]
    pub open_points: Vec<String>,
    /// The latest one of each other participant.
    #[serde(default)]
    pub checks: Vec<CheckedConclusion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_by: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckedConclusion {
    pub entry_id: String,
    pub author: String,
    pub speaker: String,
    pub at: UtcTimestamp,
    pub result: ConclusionCheck,
    pub evidence: Vec<String>,
}

/// Whether the participants agree on a conclusion (FR-018, FR-019).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConclusionState {
    /// One participant says so, and nobody else confirmed it.
    Alone,
    /// Another participant checked it and agrees, and nothing contradicts it.
    Agreed,
    /// Somebody found otherwise, or its Issue has an open disagreement.
    Disputed,
    Replaced,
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
    /// Whose word it waits for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub awaiting: Vec<DiscussionCall>,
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
    #[serde(default)]
    pub conclusions: Vec<BoardConclusion>,
}

impl Default for BoardDiscussionStore {
    fn default() -> Self {
        Self {
            version: DISCUSSION_STORE_VERSION,
            questions: Vec::new(),
            disagreements: Vec::new(),
            conclusions: Vec::new(),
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
        entry.discussion.is_some() || entry.conclusion.is_some() || entry.parent_id.is_some()
    }

    /// Fold one entry; `true` when the store changed.
    pub fn apply_entry(&mut self, entry: &BoardEntry) -> bool {
        let concluded = self.conclude(entry);
        self.discuss(entry) || concluded
    }

    fn conclude(&mut self, entry: &BoardEntry) -> bool {
        let (author, speaker) = (entry.author.clone(), speaker(entry).to_string());
        match &entry.conclusion {
            None => false,
            Some(BoardConclusionAct::Propose {
                evidence,
                open_points,
                replaces,
            }) => {
                if self.conclusion(&entry.id).is_some() {
                    return false;
                }
                let before = self.conclusions.iter_mut();
                if let Some(before) = before
                    .filter(|it| it.replaced_by.is_none())
                    .find(|it| Some(&it.entry_id) == replaces.as_ref())
                {
                    before.replaced_by = Some(entry.id.clone());
                }
                self.conclusions.push(BoardConclusion {
                    entry_id: entry.id.clone(),
                    author,
                    speaker,
                    owners: entry.related_owners.clone(),
                    at: entry.created_at,
                    evidence: evidence.clone(),
                    open_points: open_points.clone(),
                    checks: Vec::new(),
                    replaced_by: None,
                });
                true
            }
            Some(BoardConclusionAct::Check {
                conclusion_id,
                result,
                evidence,
            }) => {
                let Some(conclusion) = self.conclusions.iter_mut().find(|it| {
                    &it.entry_id == conclusion_id
                        && it.speaker != speaker
                        && it.checks.iter().all(|check| check.entry_id != entry.id)
                }) else {
                    return false;
                };
                conclusion.checks.retain(|check| check.speaker != speaker);
                conclusion.checks.push(CheckedConclusion {
                    entry_id: entry.id.clone(),
                    author,
                    speaker,
                    at: entry.created_at,
                    result: *result,
                    evidence: evidence.clone(),
                });
                true
            }
        }
    }

    pub fn conclusion(&self, id: &str) -> Option<&BoardConclusion> {
        self.conclusions.iter().find(|it| it.entry_id == id)
    }

    pub fn state_of(&self, conclusion: &BoardConclusion) -> ConclusionState {
        let found = |result| conclusion.checks.iter().any(|check| check.result == result);
        let contradicted = self.open_disagreements().any(|open| {
            open.finding_ids.contains(&conclusion.entry_id)
                || open.owners.iter().any(|it| conclusion.owners.contains(it))
        });
        if conclusion.replaced_by.is_some() {
            ConclusionState::Replaced
        } else if contradicted || found(ConclusionCheck::Differs) {
            ConclusionState::Disputed
        } else if found(ConclusionCheck::Agrees) {
            ConclusionState::Agreed
        } else {
            ConclusionState::Alone
        }
    }

    /// As [`Self::check`], for the participant that is about to post `act`.
    pub fn check_conclusion(
        &self,
        act: &BoardConclusionAct,
        speaker: &str,
    ) -> std::result::Result<(), String> {
        let named = match act {
            BoardConclusionAct::Propose { replaces, .. } => replaces.as_ref(),
            BoardConclusionAct::Check { conclusion_id, .. } => Some(conclusion_id),
        };
        let Some(id) = named else { return Ok(()) };
        let Some(conclusion) = self.conclusion(id) else {
            return Err(format!("no conclusion {id} on the Board"));
        };
        if let Some(newer) = &conclusion.replaced_by {
            return Err(format!("conclusion {id} was replaced by {newer}"));
        }
        if matches!(act, BoardConclusionAct::Check { .. }) && conclusion.speaker == speaker {
            return Err(format!(
                "conclusion {id} is your own; another participant has to check it"
            ));
        }
        Ok(())
    }

    fn discuss(&mut self, entry: &BoardEntry) -> bool {
        if entry.discussion.is_none() && self.person_reply(entry) {
            return true;
        }
        let heard = self.hear(entry);
        self.act(entry) || heard
    }

    fn act(&mut self, entry: &BoardEntry) -> bool {
        match &entry.discussion {
            None => false,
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
                    awaiting: calls(entry).collect(),
                    thread: Vec::new(),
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
                question.awaiting.clear();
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
                    awaiting: calls(entry).collect(),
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
                open.awaiting.clear();
                true
            }
        }
    }

    /// Count a post of a question to another person. Posts of this machine's
    /// other agents stay out: only what the other person can read counts.
    fn person_reply(&mut self, entry: &BoardEntry) -> bool {
        let introduces = |part: &PersonQuestion| part.introduces.is_some();
        if entry.person_question.as_ref().is_some_and(introduces) {
            return false;
        }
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

    /// Take `entry` into the threads it was written in: under the post that
    /// opened them, under a reply there, or by naming them.
    fn hear(&mut self, entry: &BoardEntry) -> bool {
        let named = match &entry.discussion {
            Some(BoardDiscussionAct::AddEvidence {
                disagreement_id, ..
            }) => Some(disagreement_id),
            _ => None,
        };
        let under = |id: &String, thread: &[String]| {
            !thread.contains(&entry.id)
                && (named == Some(id)
                    || entry
                        .parent_id
                        .as_ref()
                        .is_some_and(|parent| parent == id || thread.contains(parent)))
        };
        // A question of its own answers this thread, and calls and is counted
        // in the one it opens.
        let opens = matches!(
            entry.discussion,
            Some(BoardDiscussionAct::AskQuestion | BoardDiscussionAct::OpenDisagreement { .. })
        );
        let mut heard = false;
        let mut take = |thread: &mut Vec<String>, awaiting: &mut Vec<DiscussionCall>| {
            if opens {
                let before = awaiting.len();
                awaiting.retain(|call| !wrote(entry, &call.agent));
                heard |= before != awaiting.len();
            } else {
                answer_and_call(awaiting, entry);
                thread.push(entry.id.clone());
                heard = true;
            }
        };
        for question in &mut self.questions {
            if question.closing.is_none()
                && question.person.is_none()
                && under(&question.entry_id, &question.thread)
            {
                take(&mut question.thread, &mut question.awaiting);
            }
        }
        for item in &mut self.disagreements {
            if item.closing.is_none() && under(&item.entry_id, &item.thread) {
                if entry.discussion.is_none() {
                    item.turn(entry);
                }
                take(&mut item.thread, &mut item.awaiting);
            }
        }
        heard
    }

    pub fn awaits_anyone(&self) -> bool {
        self.questions.iter().any(|it| !it.awaiting.is_empty())
            || self.disagreements.iter().any(|it| !it.awaiting.is_empty())
    }

    /// The open threads that wait for the agent of `session_id` on `branch`,
    /// each with the post that called it.
    pub fn calls_for<'a>(
        &'a self,
        session_id: &'a str,
        branch: &'a str,
    ) -> impl Iterator<Item = (&'a str, &'a DiscussionCall)> {
        let is_for = move |call: &DiscussionCall| {
            call.agent.strip_prefix("session:") == Some(session_id)
                || (!branch.is_empty() && call.agent.strip_prefix("branch:") == Some(branch))
        };
        let questions = self
            .open_questions()
            .map(|item| (item.entry_id.as_str(), &item.awaiting));
        let disagreements = self
            .open_disagreements()
            .map(|item| (item.entry_id.as_str(), &item.awaiting));
        questions
            .chain(disagreements)
            .filter_map(move |(id, awaiting)| {
                awaiting
                    .iter()
                    .find(|call| is_for(call))
                    .map(|call| (id, call))
            })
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
        let kept: Vec<_> = self
            .conclusions
            .iter()
            .filter(|it| {
                let latest = it.checks.iter().map(|check| check.at).fold(it.at, Ord::max);
                let over = [ConclusionState::Agreed, ConclusionState::Replaced];
                latest >= cutoff || !over.contains(&self.state_of(it))
            })
            .cloned()
            .collect();
        let dropped = kept.len() != self.conclusions.len();
        self.conclusions = kept;
        let before = self.questions.len() + self.disagreements.len();
        self.questions
            .retain(|q| q.closing.as_ref().is_none_or(|c| c.at >= cutoff));
        self.disagreements
            .retain(|d| d.closing.as_ref().is_none_or(|c| c.at >= cutoff));
        dropped || before != self.questions.len() + self.disagreements.len()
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
            introduces: None,
        });
        let answer = |author_kind| {
            let mut answer = reply("b", &ask);
            answer.author_kind = author_kind;
            if answer.author_kind == AuthorKind::Agent {
                answer.person_question = Some(PersonQuestion {
                    question_id: ask.id.clone(),
                    to: None,
                    introduces: None,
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

    /// agent-seat-and-conversation FR-040.
    #[test]
    fn a_called_agent_is_awaited_until_it_answers() {
        let by = |mut entry: BoardEntry, session: &str| {
            entry.origin_session_id = Some(session.into());
            entry.origin_branch = Some(format!("work/{session}"));
            entry
        };
        let mention = |entry: &mut BoardEntry, whom: &[&str]| {
            entry.mentions = whom.iter().map(|it| it.parse().unwrap()).collect();
        };
        let mut ask = by(
            entry(
                "a",
                BoardEntryKind::Question,
                Some(BoardDiscussionAct::AskQuestion),
            ),
            "s-a",
        );
        mention(
            &mut ask,
            &[
                "session:s-b",
                "branch:work/s-c",
                "agent:codex",
                "session:s-a",
            ],
        );
        let mut store = BoardDiscussionStore::from_entries([&ask]);
        let waits = |store: &BoardDiscussionStore, session: &str| {
            let branch = format!("work/{session}");
            let call = store
                .calls_for(session, &branch)
                .next()
                .map(|(id, call)| (id.to_string(), call.entry_id.clone()));
            call
        };
        assert_eq!(store.questions[0].awaiting.len(), 2, "not a tool or itself");
        assert_eq!(waits(&store, "s-b"), Some((ask.id.clone(), ask.id.clone())));
        assert!(waits(&store, "s-c").is_some());

        let other = by(reply("d", &ask), "s-d");
        assert!(store.apply_entry(&other));
        assert!(waits(&store, "s-b").is_some(), "someone else answered");
        // A reply to a reply is on the thread, and calls the author back.
        let mut answer = by(reply("b", &other), "s-b");
        mention(&mut answer, &["session:s-a"]);
        assert!(store.apply_entry(&answer));
        assert!(!store.apply_entry(&answer), "one post counts once");
        assert_eq!(waits(&store, "s-b"), None);
        assert_eq!(
            waits(&store, "s-a"),
            Some((ask.id.clone(), answer.id.clone()))
        );
        let mut again = by(reply("a", &answer), "s-a");
        mention(&mut again, &["session:s-b"]);
        store.apply_entry(&again);
        assert_eq!(waits(&store, "s-a"), None);
        assert_eq!(waits(&store, "s-b").unwrap().1, again.id);
        // Asking back is an answer to this thread.
        let mut back = by(reply("b", &again), "s-b");
        back.kind = BoardEntryKind::Question;
        back.discussion = Some(BoardDiscussionAct::AskQuestion);
        store.apply_entry(&back);
        assert_eq!(waits(&store, "s-b"), None);

        store.apply_entry(&entry(
            "a",
            BoardEntryKind::Status,
            Some(BoardDiscussionAct::CloseQuestion {
                question_id: ask.id.clone(),
                ending: QuestionEnding::Withdrawn,
                evidence: vec![],
            }),
        ));
        assert_eq!(waits(&store, "s-c"), None, "nobody is awaited any more");

        let mut open = by(
            entry(
                "a",
                BoardEntryKind::Impact,
                Some(BoardDiscussionAct::OpenDisagreement {
                    finding_ids: ["left".into(), "right".into()],
                }),
            ),
            "s-a",
        );
        mention(&mut open, &["session:s-b"]);
        store.apply_entry(&open);
        assert_eq!(waits(&store, "s-b").unwrap().0, open.id);
        // Naming the thread is enough; it need not be written under it.
        store.apply_entry(&by(
            entry(
                "b",
                BoardEntryKind::Impact,
                Some(BoardDiscussionAct::AddEvidence {
                    disagreement_id: open.id.clone(),
                    evidence: vec!["run 55".into()],
                }),
            ),
            "s-b",
        ));
        assert_eq!(waits(&store, "s-b"), None);
        let saved = serde_json::to_string(&store).unwrap();
        assert_eq!(
            serde_json::from_str::<BoardDiscussionStore>(&saved).unwrap(),
            store
        );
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

    fn concludes(author: &str, act: BoardConclusionAct) -> BoardEntry {
        let mut entry = entry(author, BoardEntryKind::Status, None);
        entry.related_owners = vec!["7".into()];
        entry.conclusion = Some(act.normalized().unwrap());
        entry
    }

    fn proposal(replaces: Option<&BoardEntry>) -> BoardConclusionAct {
        BoardConclusionAct::Propose {
            evidence: vec!["a.rs:1".into()],
            open_points: vec![],
            replaces: replaces.map(|entry| entry.id.clone()),
        }
    }

    fn check_of(entry: &BoardEntry, result: ConclusionCheck) -> BoardConclusionAct {
        BoardConclusionAct::Check {
            conclusion_id: entry.id.clone(),
            result,
            evidence: vec!["b.rs:2".into()],
        }
    }

    /// FR-018, FR-019 (AC-002, AC-004): one participant never agrees alone.
    #[test]
    fn a_conclusion_is_agreed_only_when_another_participant_confirms_it() {
        use ConclusionCheck::{Agrees, CannotCheck, Differs};
        let said = concludes("a", proposal(None));
        let mut entries = vec![said.clone()];
        let mut state_after = |entry: BoardEntry| {
            entries.push(entry);
            let store = BoardDiscussionStore::from_entries(&entries);
            store.state_of(store.conclusion(&said.id).unwrap())
        };
        assert_eq!(
            state_after(concludes("a", check_of(&said, Agrees))),
            ConclusionState::Alone
        );
        assert_eq!(
            state_after(concludes("b", check_of(&said, CannotCheck))),
            ConclusionState::Alone
        );
        assert_eq!(
            state_after(concludes("b", check_of(&said, Agrees))),
            ConclusionState::Agreed
        );
        assert_eq!(
            state_after(concludes("c", check_of(&said, Differs))),
            ConclusionState::Disputed
        );
        // The later check of the same participant is the one that counts.
        assert_eq!(
            state_after(concludes("c", check_of(&said, Agrees))),
            ConclusionState::Agreed
        );
        let mut open = entry(
            "b",
            BoardEntryKind::Status,
            Some(BoardDiscussionAct::OpenDisagreement {
                finding_ids: ["left".into(), "right".into()],
            }),
        );
        open.related_owners = vec!["7".into()];
        let mut close = entry(
            "b",
            BoardEntryKind::Status,
            Some(BoardDiscussionAct::CloseDisagreement {
                disagreement_id: open.id.clone(),
                ending: DisagreementEnding::Withdrawn,
                evidence: vec![],
            }),
        );
        close.related_owners = vec!["7".into()];
        assert_eq!(state_after(open), ConclusionState::Disputed);
        assert_eq!(state_after(close), ConclusionState::Agreed);
        let newer = concludes("a", proposal(Some(&said)));
        assert_eq!(state_after(newer), ConclusionState::Replaced);
    }

    #[test]
    fn a_check_that_proves_nothing_is_refused() {
        let said = concludes("a", proposal(None));
        let mut store = BoardDiscussionStore::from_entries([&said]);
        let agrees = check_of(&said, ConclusionCheck::Agrees);
        store.check_conclusion(&agrees, "b").unwrap();
        let own = store.check_conclusion(&agrees, "a").unwrap_err();
        assert!(own.contains("your own"), "{own}");
        let unknown = check_of(&concludes("a", proposal(None)), ConclusionCheck::Agrees);
        assert!(store.check_conclusion(&unknown, "b").is_err());
        store.apply_entry(&concludes("a", proposal(Some(&said))));
        assert!(store.check_conclusion(&agrees, "b").is_err());

        let bare = |result| BoardConclusionAct::Check {
            conclusion_id: "c".into(),
            result,
            evidence: vec![" ".into()],
        };
        assert!(bare(ConclusionCheck::Agrees).normalized().is_err());
        assert!(bare(ConclusionCheck::Differs).normalized().is_err());
        bare(ConclusionCheck::CannotCheck).normalized().unwrap();
        let unproven = BoardConclusionAct::Propose {
            evidence: vec![],
            open_points: vec![],
            replaces: None,
        };
        assert!(unproven.normalized().is_err());
    }

    /// Another gwt may not know the act. The post itself stays readable, and
    /// the index of a gwt that knows no conclusions is not trusted.
    #[test]
    fn a_conclusion_travels_beside_the_act_that_older_versions_know() {
        let said = concludes("a", proposal(None));
        let json = serde_json::to_value(&said).unwrap();
        assert!(json.get("discussion").is_none());
        assert_eq!(json["conclusion"]["type"], "propose");
        let mut settled = concludes("b", check_of(&said, ConclusionCheck::Agrees));
        settled.created_at = UtcTimestamp::UNIX_EPOCH;
        let mut old = said.clone();
        old.created_at = UtcTimestamp::UNIX_EPOCH;
        let mut store = BoardDiscussionStore::from_entries([&old]);
        assert!(!store.prune_closed_before(UtcTimestamp::now()));
        store.apply_entry(&settled);
        assert!(store.prune_closed_before(UtcTimestamp::now()));
        assert!(store.conclusions.is_empty());
    }
}
