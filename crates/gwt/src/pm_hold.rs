//! Why a Project Manager does not answer, when it is not its provider's quota
//! ([`crate::pm_limit`]). The chat says so, with the button that puts it right,
//! instead of showing a PM that is silent.

use serde::Serialize;

use crate::pm_registry::{PmStartBlock, PmStartBlockKind};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "why", rename_all = "snake_case")]
pub enum PmHold {
    /// Its terminal is on the way.
    Starting,
    /// No terminal runs it.
    Stopped {
        /// Why the last start was refused, if one was.
        #[serde(skip_serializing_if = "Option::is_none")]
        block: Option<HoldBlock>,
    },
    /// Something in its terminal waits for the person's answer.
    Asking {
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    /// Its tool has to be signed in to again.
    SignedOut { tool: String },
    /// No account of its tool can carry this conversation on.
    NoAccount { detail: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HoldBlock {
    pub kind: PmStartBlockKind,
    pub reason: String,
    /// What the person has to do.
    pub required_operation: String,
    pub restart_clears_it: bool,
}

impl From<PmStartBlock> for HoldBlock {
    fn from(block: PmStartBlock) -> Self {
        Self {
            kind: block.kind,
            reason: block.reason,
            required_operation: block.required_operation,
            restart_clears_it: block.restart_clears_it,
        }
    }
}

impl PmHold {
    /// Say why the last start was refused, where no terminal runs it.
    pub fn explain(&mut self, refused: Option<PmStartBlock>) {
        if let Self::Stopped { block } = self {
            *block = refused.map(Into::into);
        }
    }
}

/// How the detail of an agent ends that gwt tells to go on, once.
pub const GOES_ON_BY_ITSELF: &str = "gwt tells it so in a minute.";

/// Read a window that waits, and not for its quota.
pub fn of_waiting_window(detail: Option<&str>) -> PmHold {
    let detail = detail.map(str::trim).filter(|detail| !detail.is_empty());
    if detail == Some(crate::pm_limit::RESUMING_ELSEWHERE) {
        return PmHold::Starting;
    }
    if let Some((tool, _)) =
        detail.and_then(|detail| detail.split_once(" reauthentication required"))
    {
        return PmHold::SignedOut { tool: tool.into() };
    }
    match detail.and_then(|detail| detail.strip_prefix(crate::pm_limit::WAITING_TO_RESUME)) {
        Some(rest) => PmHold::NoAccount {
            detail: rest.replacen(')', ".", 1).replace("..", "."),
        },
        None => PmHold::Asking {
            detail: detail.map(shown),
        },
    }
}

/// What a window that waits needs from the person: an answer, its tool signed
/// in to again, or an account that can take the work on. `Some(None)` is a
/// question its tool does not name.
///
/// With a usage limit, on the way to another account, or after an error that
/// passes, gwt goes on by itself (decision-queue FR-019).
pub fn asked_of_the_person(detail: Option<&str>) -> Option<Option<String>> {
    if detail.is_some_and(|detail| {
        crate::pm_limit::from_status_detail(detail).is_some() || detail.ends_with(GOES_ON_BY_ITSELF)
    }) {
        return None;
    }
    match of_waiting_window(detail) {
        PmHold::Asking { detail } => Some(detail),
        PmHold::SignedOut { tool } => Some(Some(format!("Sign in to {tool} again"))),
        PmHold::NoAccount { detail } => Some(Some(format!("It cannot go on: {detail}"))),
        PmHold::Starting | PmHold::Stopped { .. } => None,
    }
}

/// Whether gwt goes on with an agent that waits although it has no process: at
/// its limit, on the way to another account, or once it is signed in again. A
/// question ends with the process that asked it.
pub fn goes_on_without_its_process(detail: Option<&str>) -> bool {
    asked_of_the_person(detail).is_none()
        || !matches!(of_waiting_window(detail), PmHold::Asking { .. })
}

/// What a window that waits says, for a person to read. A question stays as it
/// is. Of a failure of the tool the reason stays, and no secret.
pub fn shown(detail: &str) -> String {
    // `describe_provider_api_error`
    const CUT: usize = 160;
    const NEAR: usize = 8;
    const ENDS: &str = " \u{2014} the turn ended";
    if !["Provider API error", "Turn stopped"]
        .iter()
        .any(|begins| detail.starts_with(begins))
    {
        return detail.to_owned();
    }
    let (why, rest) = match detail.rfind(ENDS) {
        Some(at) => detail.split_at(at),
        None => (detail, ""),
    };
    // The reason stands after the tool and the status. A long one was cut, and
    // what is left of its last word can be a part of a secret that nothing
    // tells any more. The cut also takes dots and dashes from its end, so a
    // reason that comes close to the limit counts as cut.
    let reason = why.split_once(": ").map_or(why, |(_, reason)| reason);
    let why = match why.rsplit_once(char::is_whitespace) {
        Some((whole, _)) if reason.chars().count() + NEAR > CUT => format!("{whole} \u{2026}"),
        _ => why.to_owned(),
    };
    crate::pm_conversation::masked_failure(&why) + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_waiting_window_asks_or_has_no_account_to_go_on_with() {
        let no_account = |detail: &str| PmHold::NoAccount {
            detail: detail.into(),
        };
        for (detail, hold) in [
            (None, PmHold::Asking { detail: None }),
            (Some(" "), PmHold::Asking { detail: None }),
            (Some("Resuming with another account"), PmHold::Starting),
            (
                Some("Approval needed"),
                PmHold::Asking {
                    detail: Some("Approval needed".into()),
                },
            ),
            (
                Some("Codex reauthentication required; sign in to the provider CLI, then retry the Issue."),
                PmHold::SignedOut {
                    tool: "Codex".into(),
                },
            ),
            (
                Some("Waiting to resume (no signed-in account for this tool)"),
                no_account("no signed-in account for this tool."),
            ),
            (
                Some(
                    "Waiting to resume (other tools only). Start a new conversation to use: Codex.",
                ),
                no_account("other tools only. Start a new conversation to use: Codex."),
            ),
        ] {
            assert_eq!(of_waiting_window(detail), hold, "{detail:?}");
        }
    }

    /// Only a reason that was cut loses its last word. The name of the tool
    /// and the status in front of it are no part of its length.
    #[test]
    fn a_reason_that_was_not_cut_keeps_its_last_word() {
        const HEAD: &str = "Provider API error (claude) HTTP 529: ";
        const ENDS: &str =
            " \u{2014} the turn ended and the pane cannot resume until a person clears the cause.";
        let whole = format!("529 the service is busy{} try again later", " and".repeat(22));
        assert_eq!(whole.chars().count(), 127);
        let told = format!("{HEAD}{whole}{ENDS}");
        assert!(format!("{HEAD}{whole}").chars().count() > 160);
        assert_eq!(shown(&told), told);
        // The tool cuts at 160 characters, here in the middle of a word.
        let cut = format!("529 the service is busy{} unfinishedwo", " and".repeat(31));
        assert_eq!(cut.chars().count(), 160);
        let kept = cut.rsplit_once(' ').unwrap().0;
        assert_eq!(
            shown(&format!("{HEAD}{cut}{ENDS}")),
            format!("{HEAD}{kept} \u{2026}{ENDS}")
        );
    }
}
