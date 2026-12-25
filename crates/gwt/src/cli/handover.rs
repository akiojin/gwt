//! `handover.*` operations: what one conversation leaves to the next
//! (Issue #9052).

use gwt_core::timestamp::UtcTimestamp;
use gwt_github::{client::ApiError, SpecOpsError};

use super::pm::ambient_session_id;
use crate::conversation_move::{self, Notes};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoverCommand {
    /// `handover.read`: the conversation this Session took over, or `session`
    /// when that was taken over before.
    Read {
        session: Option<String>,
        before: Option<String>,
    },
    /// `handover.save`: what the next conversation has to know from this one.
    Save(Notes),
}

pub(super) fn run(command: HandoverCommand, out: &mut String) -> Result<i32, SpecOpsError> {
    let failed = |message: String| SpecOpsError::from(ApiError::Unexpected(message));
    let session = ambient_session_id()
        .ok_or_else(|| failed("handover.*: only a Session of gwt can use this".into()))?;
    let value = match command {
        HandoverCommand::Read {
            session: from,
            before,
        } => {
            let page = conversation_move::read_page(&session, from.as_deref(), before.as_deref())
                .map_err(|error| failed(format!("handover.read: {error}")))?;
            serde_json::to_value(page).map_err(|error| failed(error.to_string()))?
        }
        HandoverCommand::Save(notes) => {
            conversation_move::save_notes(&session, notes, UtcTimestamp::now())
                .map_err(|error| failed(format!("handover.save: {error}")))?;
            serde_json::json!({ "saved": true })
        }
    };
    out.push_str(&value.to_string());
    out.push('\n');
    Ok(0)
}
