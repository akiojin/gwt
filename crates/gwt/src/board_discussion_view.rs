//! What a Board screen, an Issue's detail and an agent see of a project's open
//! questions, disagreements and the Board's GitHub side.

use std::path::Path;

use gwt_core::{
    coordination::{
        self, BoardConclusion, BoardConclusionAct, BoardDisagreement, BoardDiscussionAct,
        BoardDiscussionStore, BoardEntryDraft, BoardQuestion, ConclusionState,
    },
    Result,
};
use serde::Serialize;

use crate::board_discussions::{self, BoardSharing};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DisagreementView {
    #[serde(flatten)]
    pub item: BoardDisagreement,
    /// Two round trips without new evidence: it belongs to the decision maker
    /// now (multi-agent-discussion-mode FR-027).
    pub stalled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConclusionView {
    /// Only `agreed` was confirmed by somebody else (FR-018, FR-019).
    pub state: ConclusionState,
    #[serde(flatten)]
    pub item: BoardConclusion,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BoardDiscussionState {
    /// Open ones and those closed within the last 30 days, oldest first.
    pub questions: Vec<BoardQuestion>,
    pub disagreements: Vec<DisagreementView>,
    /// What an agent concluded, and whether another one confirmed it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conclusions: Vec<ConclusionView>,
    /// `None` while the Board is not shared on GitHub Discussions.
    pub sharing: Option<BoardSharing>,
}

/// `owner` narrows to one Issue; `8151` and `#8151` both work.
pub fn load(root: &Path, owner: Option<&str>) -> Result<BoardDiscussionState> {
    let store = coordination::load_discussion_store(root)?;
    let owner = owner.map(|owner| owner.trim().trim_start_matches('#').to_string());
    let concerns = |owners: &[String]| {
        owner.as_ref().is_none_or(|owner| {
            owners
                .iter()
                .any(|candidate| candidate.trim().trim_start_matches('#') == owner)
        })
    };
    let conclusions = store
        .conclusions
        .iter()
        .filter(|item| concerns(&item.owners))
        .map(|item| ConclusionView {
            state: store.state_of(item),
            item: item.clone(),
        })
        .collect();
    let BoardDiscussionStore {
        questions,
        disagreements,
        ..
    } = store;
    Ok(BoardDiscussionState {
        questions: questions
            .into_iter()
            .filter(|question| concerns(&question.owners))
            .collect(),
        disagreements: disagreements
            .into_iter()
            .filter(|item| concerns(&item.owners))
            .map(|item| DisagreementView {
                stalled: item.is_stalled(),
                item,
            })
            .collect(),
        conclusions,
        sharing: board_discussions::sharing(root),
    })
}

/// `None` when there is nothing to show, which is every project until a
/// question is asked or sharing is turned on.
pub fn load_for_screen(root: &Path) -> Option<BoardDiscussionState> {
    match load(root, None) {
        Ok(state)
            if state.questions.is_empty()
                && state.disagreements.is_empty()
                && state.conclusions.is_empty()
                && state.sharing.is_none() =>
        {
            None
        }
        Ok(state) => Some(state),
        Err(error) => {
            tracing::warn!(%error, "cannot read the Board's open questions");
            None
        }
    }
}

/// As [`attach`], for a conclusion. `speaker` is the session that posts, or the
/// author when there is none.
pub fn attach_conclusion(
    root: &Path,
    draft: &mut BoardEntryDraft,
    act: BoardConclusionAct,
    speaker: &str,
) -> std::result::Result<(), String> {
    let act = act.normalized()?;
    let store = coordination::load_discussion_store(root).map_err(|error| error.to_string())?;
    store.check_conclusion(&act, speaker)?;
    let subject = match &act {
        BoardConclusionAct::Propose { replaces, .. } => replaces.as_deref(),
        BoardConclusionAct::Check { conclusion_id, .. } => Some(conclusion_id.as_str()),
    };
    if let Some(conclusion) = subject.and_then(|id| store.conclusion(id)) {
        if draft.parent_id.is_none() {
            draft.parent_id = Some(conclusion.entry_id.clone());
        }
        if draft.related_owners.is_empty() {
            draft.related_owners = conclusion.owners.clone();
        }
    }
    draft.conclusion = Some(act);
    Ok(())
}

/// Check `act` against the record and place the post in the thread and Issue
/// it is about, unless the author chose others.
pub fn attach(
    root: &Path,
    draft: &mut BoardEntryDraft,
    act: BoardDiscussionAct,
) -> std::result::Result<(), String> {
    let act = act.normalized()?;
    let store = coordination::load_discussion_store(root).map_err(|error| error.to_string())?;
    store.check(&act)?;
    if let BoardDiscussionAct::CloseQuestion { question_id, .. } = &act {
        if store
            .question(question_id)
            .is_some_and(|question| question.person.is_some())
        {
            // Closed here alone, it would stay open for the other person.
            return Err(format!(
                "question {question_id} is put to another person; the PM closes it with pm.team_question.change"
            ));
        }
    }
    let subject = match &act {
        BoardDiscussionAct::CloseQuestion { question_id, .. } => store
            .question(question_id)
            .map(|question| (question_id, &question.owners)),
        BoardDiscussionAct::AddEvidence {
            disagreement_id, ..
        }
        | BoardDiscussionAct::CloseDisagreement {
            disagreement_id, ..
        } => store
            .open_disagreements()
            .find(|item| &item.entry_id == disagreement_id)
            .map(|item| (disagreement_id, &item.owners)),
        BoardDiscussionAct::AskQuestion => {
            if draft.kind != coordination::BoardEntryKind::Question {
                return Err("only a question post can ask a question".into());
            }
            None
        }
        BoardDiscussionAct::OpenDisagreement { finding_ids } => {
            for id in finding_ids {
                if !coordination::board_entry_exists(root, id).map_err(|error| error.to_string())? {
                    return Err(format!("no Board entry {id}"));
                }
            }
            None
        }
    };
    if let Some((id, owners)) = subject {
        if draft.parent_id.is_none() {
            draft.parent_id = Some(id.clone());
        }
        if draft.related_owners.is_empty() {
            draft.related_owners = owners.clone();
        }
    }
    draft.discussion = Some(act);
    Ok(())
}
