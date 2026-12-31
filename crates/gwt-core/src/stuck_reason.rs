//! What a stuck task waits for (work-item-model-unification FR-015).
//!
//! A task is stuck when the reason it cannot go on is known and it resumes once
//! that reason is gone. The reason is always two things: one of six kinds, and
//! the words of whoever stopped.

use serde::{Deserialize, Serialize};

use crate::board_escalation::labelled_values;

/// The labels that open the line naming the kind in a `blocked` post.
pub const STUCK_KIND_LABELS: &[&str] = &["待ちの種類", "waiting for", "waits for"];

const REASON_CHARS: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StuckKind {
    /// Another task has to finish first.
    Dependency,
    /// A person or the PM has to decide.
    Decision,
    /// Facts are missing: an answer, a log, a measured result.
    Information,
    /// A tool, a permission, a release or another computer is not ready.
    Environment,
    /// Someone else holds the same files, branch or task.
    Conflict,
    /// A service or a party outside the project has to act.
    External,
}

impl StuckKind {
    pub const ALL: [Self; 6] = [
        Self::Dependency,
        Self::Decision,
        Self::Information,
        Self::Environment,
        Self::Conflict,
        Self::External,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dependency => "dependency",
            Self::Decision => "decision",
            Self::Information => "information",
            Self::Environment => "environment",
            Self::Conflict => "conflict",
            Self::External => "external",
        }
    }

    pub fn japanese(self) -> &'static str {
        match self {
            Self::Dependency => "依存",
            Self::Decision => "判断",
            Self::Information => "情報",
            Self::Environment => "環境",
            Self::Conflict => "競合",
            Self::External => "外部",
        }
    }

    /// Read a kind as people write it: `decision`, `判断`, `判断待ち`.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text
            .trim()
            .trim_matches(['*', '_', '`', '。', '.', '「', '」'])
            .trim();
        let japanese = text.strip_suffix("待ち").unwrap_or(text);
        Self::ALL
            .into_iter()
            .find(|kind| text.eq_ignore_ascii_case(kind.as_str()) || japanese == kind.japanese())
    }

    /// The kind a `blocked` body names. Output quoted above may look like that
    /// line, so the last one with a kind counts.
    pub fn declared_in(body: &str) -> Option<Self> {
        labelled_values(body, STUCK_KIND_LABELS)
            .filter_map(Self::parse)
            .last()
    }
}

/// Why a task is stuck.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StuckReason {
    /// `None` only for a post written before the kind was asked for: gwt says
    /// that it does not know rather than guess.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<StuckKind>,
    pub reason: String,
}

impl StuckReason {
    pub fn new(kind: StuckKind, reason: impl Into<String>) -> Self {
        Self {
            kind: Some(kind),
            reason: reason.into(),
        }
    }

    /// The kind and the cause a `blocked` post states.
    pub fn from_blocked_body(body: &str) -> Self {
        let filled = |labels: &[&str]| {
            labelled_values(body, labels)
                .find(|value| !value.is_empty())
                .map(str::to_string)
        };
        let reason = filled(&["原因", "cause", "root cause", "why"])
            .or_else(|| filled(&["事象", "symptom", "what happened", "observed"]))
            .or_else(|| {
                body.lines()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_default();
        Self {
            kind: StuckKind::declared_in(body),
            reason: shortened(&reason),
        }
    }
}

fn shortened(text: &str) -> String {
    if text.chars().count() <= REASON_CHARS {
        return text.to_string();
    }
    let mut short: String = text.chars().take(REASON_CHARS).collect();
    short.push('…');
    short
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kind_is_read_as_people_write_it() {
        for kind in StuckKind::ALL {
            for text in [
                kind.as_str().to_string(),
                kind.as_str().to_uppercase(),
                kind.japanese().to_string(),
                format!(" **{}待ち** ", kind.japanese()),
            ] {
                assert_eq!(StuckKind::parse(&text), Some(kind), "{text}");
            }
            assert_eq!(serde_json::to_value(kind).unwrap(), kind.as_str());
        }
        for text in ["", "待ち", "someone", "decision or information"] {
            assert_eq!(StuckKind::parse(text), None, "{text}");
        }
    }

    #[test]
    fn a_blocked_post_gives_its_kind_and_cause() {
        let stuck = StuckReason::from_blocked_body(
            "事象: 拒否された\n```\nWaiting for: conflict\n```\n原因: 保存先が決まっていない\n依頼: 決めてほしい\n再開条件: 決まること\n待ちの種類: 判断待ち",
        );
        assert_eq!(
            stuck,
            StuckReason::new(StuckKind::Decision, "保存先が決まっていない")
        );
        let english = StuckReason::from_blocked_body(
            "- **Symptom:** build fails\n- **Cause:** no signing key\n- **Request:** add it\n- **Resume:** key exists\n- **Waiting for:** environment",
        );
        assert_eq!(
            english,
            StuckReason::new(StuckKind::Environment, "no signing key")
        );
    }

    #[test]
    fn an_older_post_keeps_its_words_and_no_guessed_kind() {
        let older = StuckReason::from_blocked_body(
            "事象: 拒否\n原因: immutable\n依頼: fresh launch\n再開条件: 新 pane",
        );
        assert_eq!(older.kind, None);
        assert_eq!(older.reason, "immutable");
        assert_eq!(
            StuckReason::from_blocked_body("free text only").reason,
            "free text only"
        );
        let long = StuckReason::from_blocked_body(&format!("Cause: {}", "あ".repeat(400)));
        assert_eq!(long.reason.chars().count(), 301);
    }
}
