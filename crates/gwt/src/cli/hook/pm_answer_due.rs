//! A PM in the middle of a long round learns that the user still waits for an
//! answer (pm-agent FR-225).
//!
//! The user sees only the words that end a turn. A message that joins a round
//! of supervision gets its answer after the last step of that round, however
//! soon the PM did what it asks for.

use std::{
    fs,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use gwt_core::timestamp::UtcTimestamp;
use serde::{Deserialize, Serialize};

/// How long a PM works on a message before gwt says anything.
const FIRST_NOTICE_SECS: i64 = 60;
/// How long until it is told again in the same turn.
const NEXT_NOTICE_SECS: i64 = 120;
/// A turn that somebody broke off has no end. What was written before it is
/// then no measure for a message that starts another one.
const SAME_TURN_SECS: i64 = 30 * 60;
/// What one look at the tool's own record reads, from its end.
const MAX_RECORD_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct AnswerDue {
    /// The oldest message of the user that no turn has ended for.
    #[serde(default)]
    since: Option<UtcTimestamp>,
    #[serde(default)]
    told_at: Option<UtcTimestamp>,
    /// The last prompt or end of a turn. Only what came later is new.
    #[serde(default)]
    settled_at: Option<UtcTimestamp>,
}

fn state_path(worktree: &Path, session: &str) -> PathBuf {
    super::pm_reporting::project_store(worktree)
        .join("project-state/pm-answer-due")
        .join(format!(
            "{}.json",
            crate::pm_registry::pm_delivery_prompt_sha256(session)
        ))
}

fn read(path: &Path) -> io::Result<Option<AnswerDue>> {
    match fs::read(path) {
        // A damaged file costs one notice and is written anew.
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn write(path: &Path, due: &AnswerDue) -> io::Result<()> {
    let bytes = serde_json::to_vec(due).map_err(io::Error::other)?;
    // A tool call waits for this, and losing it with the power costs a notice.
    gwt_github::cache::write_atomic_with_durability(
        path,
        &bytes,
        gwt_github::cache::Durability::RenameOnly,
    )
}

fn is_from_the_user(prompt: &str) -> bool {
    !prompt.trim().is_empty() && !crate::pm_conversation::internal_prompt(prompt)
}

/// A prompt reached the registered PM `session`. One of gwt leaves a message
/// of the user that still waits as it is.
pub(super) fn prompt_came(
    worktree: &Path,
    session: &str,
    prompt: Option<&str>,
    now: UtcTimestamp,
) -> io::Result<()> {
    let path = state_path(worktree, session);
    let mut due = read(&path)?.unwrap_or_default();
    if prompt.is_some_and(is_from_the_user) {
        due.since = due
            .since
            .filter(|since| now.whole_seconds_since(*since) < SAME_TURN_SECS)
            .or(Some(now));
    }
    due.settled_at = Some(now);
    write(&path, &due)
}

/// The turn ended, and the user has read its last words.
pub(super) fn turn_ended(worktree: &Path, session: Option<&str>, now: UtcTimestamp) {
    let Some(session) = super::pm_reporting::registered_pm_session(worktree, session) else {
        return;
    };
    let ended = AnswerDue {
        settled_at: Some(now),
        ..Default::default()
    };
    if let Err(error) = write(&state_path(worktree, &session), &ended) {
        tracing::warn!(%error, "the end of a PM turn was not kept");
    }
}

/// What the PM is told before its next tool call, while the user waits.
pub(super) fn notice(
    worktree: &Path,
    session: Option<&str>,
    input: &str,
    now: UtcTimestamp,
) -> Option<String> {
    let session = super::pm_reporting::registered_pm_session(worktree, session)?;
    notice_for(&state_path(worktree, &session), input, now).unwrap_or_else(|error| {
        tracing::warn!(%error, "whether the user waits for the PM could not be read");
        None
    })
}

fn notice_for(path: &Path, input: &str, now: UtcTimestamp) -> io::Result<Option<String>> {
    let Some(mut due) = read(path)? else {
        return Ok(None);
    };
    let known = due.since.is_some();
    if !known {
        due.since = due
            .settled_at
            .and_then(|settled| written_into_the_turn(input, settled));
    }
    let Some(since) = due.since else {
        return Ok(None);
    };
    let waited = now.whole_seconds_since(since);
    let tell = waited >= FIRST_NOTICE_SECS
        && due
            .told_at
            .is_none_or(|told| now.whole_seconds_since(told) >= NEXT_NOTICE_SECS);
    if tell {
        due.told_at = Some(now);
    }
    if tell || !known {
        write(path, &due)?;
    }
    Ok(tell.then(|| {
        let minutes = waited / 60;
        let unit = if minutes == 1 { "minute" } else { "minutes" };
        format!(
            "The user wrote {minutes} {unit} ago and still sees no answer: only the words that \
             end your turn reach them. Do or start what they asked for, then end this turn with \
             the answer: what you did or started, and what is still open. Leave the rest of your \
             round of supervision for later; gwt wakes you for it."
        )
    }))
}

/// When the user wrote the first message that the running turn took in since
/// `settled`. Claude Code calls no prompt hook for such a message (Issue
/// #8086), so the tool's own record is asked.
fn written_into_the_turn(input: &str, settled: UtcTimestamp) -> Option<UtcTimestamp> {
    let input: serde_json::Value = serde_json::from_str(input).ok()?;
    let mut file = fs::File::open(input["transcript_path"].as_str()?).ok()?;
    let start = file.metadata().ok()?.len().saturating_sub(MAX_RECORD_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut record = Vec::new();
    file.take(MAX_RECORD_BYTES).read_to_end(&mut record).ok()?;
    // The first line may be cut, and is then no record.
    String::from_utf8_lossy(&record)
        .lines()
        .filter_map(crate::pm_conversation::written_into_a_turn)
        .filter(|(_, prompt)| is_from_the_user(prompt))
        .map(|(at, _)| at)
        .find(|at| *at > settled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Words of gwt, which wake a PM and come from nobody.
    const ROUND: &str = "Your claude.ai usage limit has reset. Continue the task you were working \
                         on when the limit was reached; do not repeat work that is already \
                         complete.";

    fn at(seconds: i64) -> UtcTimestamp {
        UtcTimestamp::from_unix_seconds(1_800_000_000 + seconds).unwrap()
    }

    struct Pm {
        _home: tempfile::TempDir,
        path: PathBuf,
        record: PathBuf,
    }

    impl Pm {
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let path = home.path().join("due/pm.json");
            let record = home.path().join("conversation.jsonl");
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&record, "").unwrap();
            Self {
                _home: home,
                path,
                record,
            }
        }

        fn told(&self, seconds: i64) -> Option<String> {
            let input = json!({"transcript_path": self.record}).to_string();
            notice_for(&self.path, &input, at(seconds)).unwrap()
        }

        fn records(&self, seconds: i64, prompt: &str, kind: &str) {
            self.adds(
                &json!({"type": "attachment", "timestamp": at(seconds).to_rfc3339_millis(),
                "attachment": {"type": "queued_command", "prompt": prompt,
                    "humanTurn": kind == "human", "origin": {"kind": kind}}}),
            );
        }

        fn adds(&self, line: &serde_json::Value) {
            use std::io::Write;
            let mut file = fs::OpenOptions::new()
                .append(true)
                .open(&self.record)
                .unwrap();
            writeln!(file, "{line}").unwrap();
        }
    }

    #[test]
    fn the_pm_is_told_again_until_the_user_has_an_answer() {
        let pm = Pm::new();
        assert_eq!(pm.told(0), None, "nothing is known of this PM");
        write(
            &pm.path,
            &AnswerDue {
                since: Some(at(0)),
                settled_at: Some(at(0)),
                told_at: None,
            },
        )
        .unwrap();
        assert_eq!(pm.told(59), None);
        let first = pm.told(60).unwrap();
        assert!(first.contains("wrote 1 minute ago"), "{first}");
        assert!(first.contains("end this turn with the answer"), "{first}");
        assert_eq!(pm.told(179), None);
        assert!(pm.told(180).unwrap().contains("3 minutes ago"));
        assert!(pm.told(300).unwrap().contains("5 minutes ago"));
    }

    #[test]
    fn a_message_taken_into_a_running_turn_of_claude_code_counts() {
        let pm = Pm::new();
        let settled = AnswerDue {
            settled_at: Some(at(100)),
            ..Default::default()
        };
        write(&pm.path, &settled).unwrap();
        pm.records(50, "Of a turn before.", "human");
        pm.records(120, "<task-notification>done</task-notification>", "tool");
        assert_eq!(pm.told(900), None);
        assert_eq!(read(&pm.path).unwrap(), Some(settled));
        pm.records(900, "Start both now.", "human");
        pm.records(930, "And tell me.", "human");
        assert_eq!(pm.told(940), None);
        // The record can grow past what one look reads.
        fs::write(&pm.record, "").unwrap();
        assert!(pm.told(1_020).unwrap().contains("2 minutes ago"));
    }

    #[test]
    fn a_message_taken_into_a_running_turn_of_codex_counts() {
        let pm = Pm::new();
        let settled = AnswerDue {
            settled_at: Some(at(100)),
            ..Default::default()
        };
        write(&pm.path, &settled).unwrap();
        let said = |seconds, role: &str, kind: &str, text: &str| {
            pm.adds(
                &json!({"timestamp": at(seconds).to_rfc3339_millis(), "type": "response_item",
                "payload": {"type": "message", "id": format!("m{seconds}"), "role": role,
                    "content": [{"type": kind, "text": text}]}}),
            );
        };
        said(101, "user", "input_text", ROUND);
        said(
            102,
            "user",
            "input_text",
            "<environment_context></environment_context>",
        );
        said(103, "assistant", "output_text", "I look at the queue.");
        assert_eq!(pm.told(900), None);
        said(900, "user", "input_text", "Start both now.");
        assert!(pm.told(960).unwrap().contains("1 minute ago"));
    }

    #[test]
    fn the_registered_pm_alone_is_watched_from_prompt_to_stop() {
        use gwt_core::test_support::ScopedGwtHome;

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let worktree = crate::cli::hook::pm_reporting::tests::fixture(home.path());
        let pm = Some("pm-session");
        let came = |prompt: &str, seconds: i64| {
            prompt_came(&worktree, "pm-session", Some(prompt), at(seconds)).unwrap();
        };
        let told = |session, seconds| notice(&worktree, session, "{}", at(seconds));

        // A round of supervision that nobody wrote into.
        came(ROUND, 0);
        assert_eq!(told(pm, 600), None);
        // The user writes into it, and gwt after that.
        came("Start both now.", 600);
        came(ROUND, 630);
        assert_eq!(told(Some("another-session"), 660), None);
        assert!(told(pm, 660).is_some());
        turn_ended(&worktree, Some("another-session"), at(700));
        assert!(told(pm, 800).is_some());
        turn_ended(&worktree, pm, at(810));
        assert_eq!(told(pm, 2_000), None);

        // A turn that was broken off is no measure for the next message.
        came("Never mind.", 3_000);
        came("Good morning.", 30_000);
        assert_eq!(told(pm, 30_030), None);
        assert!(told(pm, 30_060).unwrap().contains("1 minute ago"));
    }
}
