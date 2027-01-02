//! What the Project Manager found wrong while it answered, and what becomes of
//! it (pm-agent FR-231).
//!
//! An answer that says "this could be better" or "it can't be told from this"
//! leaves the work with the user, and the words of the rules alone did not
//! stop it. So the record of a turn names every such finding with the work
//! that fixes it, and gwt looks whether that work is really there.

use serde::Deserialize;
use serde_json::{json, Value};

use crate::cli::{json_envelope, CliEnv};

/// One thing that is wrong, missing or better done another way: in the answer
/// of the PM, or behind the words of the user.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Finding {
    what: String,
    /// The Issue that fixes it.
    #[serde(default)]
    issue: Option<u64>,
    /// Why that Issue does not wait for a seat yet.
    #[serde(default)]
    waits_for: Option<String>,
    /// The question to the user, where only they decide.
    #[serde(default)]
    decision: Option<String>,
    /// What the PM changed itself, or where it reported it.
    #[serde(default)]
    done: Option<String>,
}

/// What a turn says about findings. It says one or the other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Findings {
    Found(Vec<Finding>),
    /// Why there is nothing to change.
    Nothing(String),
}

/// How findings are given, for the PM that left them out.
pub(in crate::cli) const HOW: &str = "`findings`: everything your answer calls wrong, missing, \
hard to tell or better another way, and everything that bothered the user enough to ask, also when \
they only asked what something means. They do not have to ask for the repair: you decide it. For \
each: {\"what\":\"…\",\"issue\":123} with the open Issue that fixes it, which you register and \
queue now if there is none (add \"waits_for\" when it cannot be queued yet); or \"decision\":\"id\" \
of the question you registered, for what only the user decides; or \"done\":\"what you changed \
yourself\". A plain question about facts, plans or status has none: then give \
`nothing_to_change` with the reason instead, and make no Issue";

/// Parts of words that often stand where something is wrong or could be better.
/// They only make gwt ask a second time; they decide nothing.
const SIGNS: [&str; 52] = [
    "できません",
    "できない",
    "分かりません",
    "わかりません",
    "分からない",
    "わからない",
    "分かりにく",
    "わかりにく",
    "分かりづら",
    "わかりづら",
    "使いにく",
    "使いづら",
    "見にく",
    "見づら",
    "紛らわし",
    "区別",
    "判断でき",
    "適切だと",
    "べきです",
    "べきだ",
    "ほうがよい",
    "方がよい",
    "ほうが良い",
    "方が良い",
    "方がいい",
    "ほうがいい",
    "不具合",
    "おかし",
    "間違って",
    "誤って",
    "改善",
    "不要",
    "邪魔",
    "多すぎ",
    "ずっと",
    "困",
    "cannot be told",
    "can't be told",
    "can't tell",
    "cannot tell",
    "unclear",
    "confusing",
    "misleading",
    "should be",
    "would be better",
    "could be better",
    "broken",
    "a bug",
    "a defect",
    "unnecessary",
    "useless",
    "annoying",
];

/// The sentences that sound like a finding, at most five.
pub(in crate::cli) fn sounding_like_one(text: &str) -> Vec<String> {
    const LONGEST: usize = 160;
    text.split_inclusive(['。', '\n', '！', '？', '!', '?'])
        .flat_map(|part| part.split_inclusive(". "))
        .map(str::trim)
        .filter(|sentence| {
            let sentence = sentence.to_lowercase();
            SIGNS.iter().any(|sign| sentence.contains(sign))
        })
        .take(5)
        .map(|sentence| match sentence.char_indices().nth(LONGEST) {
            Some((end, _)) => format!("{}…", &sentence[..end]),
            None => sentence.to_owned(),
        })
        .collect()
}

/// Whether the words name this Issue.
pub(in crate::cli) fn names(words: &str, issue: u64) -> bool {
    let name = format!("#{issue}");
    words
        .match_indices(&name)
        .any(|(at, _)| !words[at + name.len()..].starts_with(|next: char| next.is_ascii_digit()))
}

impl Finding {
    /// Look whether the work this finding names is there.
    fn check<E: CliEnv>(&self, env: &mut E, moving: &mut Option<Vec<u64>>) -> Result<(), String> {
        let what = self.what.trim();
        let filled =
            |text: &Option<String>| text.as_ref().is_some_and(|text| !text.trim().is_empty());
        let given = [
            self.issue.is_some(),
            filled(&self.decision),
            filled(&self.done),
        ];
        if what.is_empty() || given.iter().filter(|given| **given).count() != 1 {
            return Err(format!(
                "`{what}`: say `what` it is, and one of `issue`, `decision` or `done`"
            ));
        }
        if let Some(id) = &self.decision {
            return match gwt_core::decision_queue::find(env.repo_path(), id.trim()) {
                Ok(Some(_)) => Ok(()),
                Ok(None) => Err(format!(
                    "`{what}`: there is no decision `{id}`; ask with `decision.register` first"
                )),
                // What cannot be read holds nobody up.
                Err(_) => Ok(()),
            };
        }
        let Some(number) = self.issue else {
            return Ok(());
        };
        if moving.is_none() {
            let mut found = queued_just_now(env.repo_path());
            if let Ok(status) = json_envelope::answer_of(env, "scheduler.status", json!({})) {
                found.extend(moving_issues(&status));
            }
            *moving = Some(found);
        }
        let moves = (moving.as_ref()).is_some_and(|moving| moving.contains(&number));
        match json_envelope::answer_of(env, "issue.view", json!({ "number": number })) {
            // Also a closed one can still stand in a queue.
            Ok(issue) if issue["state"] == "closed" => {
                return Err(format!(
                    "`{what}`: Issue #{number} is closed, so it fixes nothing any more; name the \
                     open one, or register it"
                ))
            }
            _ if moves => return Ok(()),
            Ok(_) => {}
            Err(error) => {
                return Err(format!(
                    "`{what}`: Issue #{number} could not be read: {error}"
                ))
            }
        }
        if !filled(&self.waits_for) {
            return Err(format!(
                "`{what}`: Issue #{number} waits in no queue, so nobody works on it; queue it with \
                 `issue.monitor.queue.push`, or say with `waits_for` what it has to wait for"
            ));
        }
        Ok(())
    }
}

/// What was put into a queue a moment ago. `scheduler.status` lists it only
/// after gwt looked at its tasks again.
fn queued_just_now(repo: &std::path::Path) -> Vec<u64> {
    crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(repo))
        .map(|prefs| {
            (prefs.terminal_queues.into_values())
                .flat_map(|queue| queue.entries)
                .map(|entry| entry.number)
                .collect()
        })
        .unwrap_or_default()
}

/// The Issues that are queued, that somebody works on, or that were delivered
/// and are being settled. Every other state, also one that is added later,
/// needs `waits_for`.
fn moving_issues(status: &Value) -> Vec<u64> {
    let queue = status["queue"].as_array().into_iter().flatten();
    let rows = status["inbox"].as_array().into_iter().flatten();
    queue
        .filter_map(Value::as_u64)
        .chain(
            rows.filter(|row| {
                matches!(
                    row["state"].as_str(),
                    Some(
                        "queued"
                            | "launching"
                            | "launched"
                            | "bundled_with"
                            | "blocked_by_claim"
                            | "merged"
                            | "awaiting_measurement"
                            | "awaiting_verification"
                    )
                )
            })
            .filter_map(|row| row["issue_number"].as_u64()),
        )
        .collect()
}

impl Findings {
    /// Every finding without work behind it, in one answer.
    pub(super) fn check<E: CliEnv>(&self, env: &mut E) -> Result<(), String> {
        let found = match self {
            Self::Nothing(reason) if reason.trim().is_empty() => {
                return Err("`nothing_to_change` needs the reason".into())
            }
            Self::Nothing(_) => return Ok(()),
            Self::Found(found) if found.is_empty() => {
                return Err("without a finding, give `nothing_to_change` with the reason".into())
            }
            Self::Found(found) => found,
        };
        let mut moving = None;
        let open: Vec<_> = found
            .iter()
            .filter_map(|finding| finding.check(env, &mut moving).err())
            .collect();
        if open.is_empty() {
            Ok(())
        } else {
            Err(open.join("; "))
        }
    }

    pub(super) fn issues(&self) -> Vec<u64> {
        match self {
            // One Issue may fix several of them.
            Self::Found(found) => (found.iter().filter_map(|finding| finding.issue))
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect(),
            Self::Nothing(_) => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The words the PM really ended with, on two evenings.
    #[test]
    fn the_answers_that_only_reported_sound_like_findings() {
        for answer in [
            "ただし、画像のように同じラベルが大量に並んでも、どの履歴か区別できません。",
            "過去の担当は「作業履歴」にまとめて、必要なときだけ開ける形が適切だと思います。",
            "この表示だけでは、何を待っているのか判断できません。",
            "The label is misleading. Two tasks run.",
        ] {
            assert_eq!(sounding_like_one(answer).len(), 1, "{answer}");
        }
        for answer in [
            "日本語対応は次の版に入ります。",
            "Two tasks run, and one waits for a review.",
        ] {
            assert!(sounding_like_one(answer).is_empty(), "{answer}");
        }
    }

    #[test]
    fn an_issue_is_named_by_its_whole_number() {
        assert!(names("直します（#12）。", 12));
        assert!(!names("直します（#123）。", 12));
    }

    #[test]
    fn an_issue_moves_while_it_waits_for_a_seat_or_runs() {
        let status = json!({"queue": [4], "inbox": [
            {"issue_number": 4, "state": "queued"}, {"issue_number": 5, "state": "launched"},
            {"issue_number": 6, "state": "not_ready"}, {"issue_number": 7, "state": "released"},
            {"issue_number": 8, "state": "skipped"}, {"issue_number": 9, "state": "needs_human"},
            {"issue_number": 10, "state": "agent_failed"}]});
        assert_eq!(moving_issues(&status), [4, 4, 5]);
    }
}
