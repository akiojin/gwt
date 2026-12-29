//! Action Obligation Records (SPEC-3248 P11 core, T-239/T-240/T-242 core).
//!
//! Every producing user prompt in an execution lane — a request-form ask to
//! implement, verify, update an Issue/SPEC, or drive a PR — creates a typed
//! obligation bound to the session. Canonical operations settle matching
//! kinds (`issue.comment` / `issue.spec.edit` → issue updates, an
//! all-passing `verify.run` → verification and implementation, `pr.create`
//! / `pr.edit` / `pr.ready` → PR work, `execution.blocked` → defers all
//! open obligations with the blocker reason), and the Stop gate refuses to
//! stop while producing obligations stay open — prose, Board posts, and PR
//! body text never settle anything (T-242).
//!
//! Non-producing prompts (status questions, design questions — no request
//! form) never arm the gate: the classifier is deliberately conservative
//! (FR-168 precedent) so over-blocking cannot creep in. Prompts are stored
//! as digests only — never raw text (no-secrets convention, T-124).
//!
//! State lives beside the other trusted records: worktree mirror at
//! `.gwt/skill-state/action-obligations.json`, authoritative copy in the
//! repo-scoped trusted store (P9b), writes under the owner write lease
//! (T-149), direct edits hook-blocked (T-120 extension).
//!
//! Follow-ups (dependent): action bundle propagation into launches (T-246),
//! completion-op rejection of
//! open obligations (T-247), gate-doctor recovery obligations (T-248),
//! evidence records with HEAD/revision binding (T-241 full).

use std::{
    fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

use gwt_core::timestamp::UtcTimestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(crate) mod user_directive;

use user_directive::UserDirective;

/// Worktree-relative path of the obligation state mirror.
pub const ACTION_OBLIGATION_STATE_RELATIVE: &str = ".gwt/skill-state/action-obligations.json";
const ACTION_OBLIGATION_REVIVAL_STATE_RELATIVE: &str =
    ".gwt/skill-state/action-obligation-revival.json";
const ACTION_OBLIGATION_REVIVAL_FILE: &str = "action-obligation-revival.json";

/// Producing obligation kinds (T-240). Status/design questions are
/// non-producing and never persisted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObligationKind {
    IssueUpdate,
    Implementation,
    Verification,
    Pr,
}

impl ObligationKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::IssueUpdate => "issue_update",
            Self::Implementation => "implementation",
            Self::Verification => "verification",
            Self::Pr => "pr",
        }
    }
}

/// How an obligation was settled (or deferred).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObligationSettlement {
    /// The canonical operation (or `deferred: <reason>`) that settled it.
    pub evidence: String,
    pub settled_at: UtcTimestamp,
}

/// One typed obligation created by a producing prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionObligation {
    pub kind: ObligationKind,
    /// sha256 (16 hex) of the prompt — digests only, never raw text.
    pub prompt_digest: String,
    pub created_at: UtcTimestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled: Option<ObligationSettlement>,
}

/// Per-worktree obligation state. One session owns a worktree at a time; a
/// new session replaces the state (intake-outcome convention).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionObligationState {
    pub session_id: String,
    pub obligations: Vec<ActionObligation>,
    /// When the user asked to pause (managed-hooks-v2 FR-152). What is asked for
    /// stays open, but holds no Stop until the word to go on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_at: Option<UtcTimestamp>,
    /// Integrity hash (P9a convention).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ObligationRevivalOutcome {
    Revived { kinds: Vec<ObligationKind> },
    Deferred { reason: String },
    PersistFailed { error: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObligationRevivalRecord {
    pub session_id: String,
    pub result: ObligationRevivalOutcome,
    pub recorded_at: UtcTimestamp,
    pub content_hash: String,
}

fn revival_record_hash(record: &ObligationRevivalRecord) -> String {
    let mut canonical = record.clone();
    canonical.content_hash.clear();
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&canonical).unwrap_or_default())
    )
}

#[cfg(test)]
std::thread_local! {
    static REVIVAL_RECORD_WRITE_FAILURES: std::cell::Cell<u8> =
        const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn set_revival_record_write_failure() {
    set_revival_record_write_failures(1);
}

#[cfg(test)]
pub(crate) fn set_revival_record_write_failures(count: u8) {
    REVIVAL_RECORD_WRITE_FAILURES.with(|slot| {
        assert!(
            slot.replace(count) == 0,
            "revival record failure injection must not be nested"
        );
    });
}

fn save_revival_record(
    worktree: &Path,
    session_id: &str,
    result: &ObligationRevivalOutcome,
) -> io::Result<()> {
    let mut record = ObligationRevivalRecord {
        session_id: session_id.to_string(),
        result: result.clone(),
        recorded_at: gwt_core::timestamp::UtcTimestamp::now(),
        content_hash: String::new(),
    };
    record.content_hash = revival_record_hash(&record);
    let serialized = serde_json::to_vec_pretty(&record)
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
    #[cfg(test)]
    REVIVAL_RECORD_WRITE_FAILURES.with(|slot| {
        let remaining = slot.get();
        if remaining > 0 {
            slot.set(remaining - 1);
            return Err(io::Error::other(
                "injected obligation revival record write failure",
            ));
        }
        Ok(())
    })?;
    crate::cli::trusted_store::write_with_mirror(
        worktree,
        ACTION_OBLIGATION_REVIVAL_FILE,
        &worktree.join(ACTION_OBLIGATION_REVIVAL_STATE_RELATIVE),
        &serialized,
    )
}

pub fn load_revival_record(
    worktree: &Path,
    session_id: &str,
) -> io::Result<Option<ObligationRevivalRecord>> {
    let contents = match crate::cli::trusted_store::read(worktree, ACTION_OBLIGATION_REVIVAL_FILE)?
    {
        Some(contents) => contents,
        None => return Ok(None),
    };
    let record = serde_json::from_str::<ObligationRevivalRecord>(&contents)
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
    let expected_content_hash = revival_record_hash(&record);
    let check = if record.session_id != session_id {
        Some(RevivalRecordCheck::Identity)
    } else if record.content_hash.is_empty() || record.content_hash != expected_content_hash {
        Some(RevivalRecordCheck::Integrity)
    } else {
        None
    };
    if let Some(check) = check {
        let path = crate::cli::trusted_store::trusted_dir_for_worktree(worktree)
            .map(|dir| dir.join(ACTION_OBLIGATION_REVIVAL_FILE))
            .unwrap_or_else(|| worktree.join(ACTION_OBLIGATION_REVIVAL_STATE_RELATIVE));
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            RevivalRecordValidationFailure {
                check,
                expected_session_id: session_id.to_string(),
                actual_session_id: record.session_id,
                expected_content_hash,
                actual_content_hash: record.content_hash,
                path: path.display().to_string(),
            },
        ));
    }
    Ok(Some(record))
}

/// Which validation rejected a revival record (Issue #5072 AC-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RevivalRecordCheck {
    /// The record belongs to another session (for example a continuation
    /// predecessor); its content may be intact.
    Identity,
    /// The stored content hash does not match the record content.
    Integrity,
}

/// Structured reason for a rejected revival record, so a reader can tell a
/// foreign-session record from a corrupted one without opening the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RevivalRecordValidationFailure {
    pub check: RevivalRecordCheck,
    pub expected_session_id: String,
    pub actual_session_id: String,
    pub expected_content_hash: String,
    pub actual_content_hash: String,
    pub path: String,
}

impl std::fmt::Display for RevivalRecordValidationFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let check = match self.check {
            RevivalRecordCheck::Identity => "identity",
            RevivalRecordCheck::Integrity => "integrity",
        };
        write!(
            f,
            "action obligation revival record failed {check} validation (session_id expected {} actual {}, content_hash expected {} actual {}, path {})",
            self.expected_session_id,
            self.actual_session_id,
            self.expected_content_hash,
            self.actual_content_hash,
            self.path
        )
    }
}

impl std::error::Error for RevivalRecordValidationFailure {}

/// The structured validation failure carried by a [`load_revival_record`]
/// error, if that is why the record was rejected.
#[must_use]
pub fn revival_record_validation_failure(
    error: &io::Error,
) -> Option<&RevivalRecordValidationFailure> {
    error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<RevivalRecordValidationFailure>())
}

/// Compute the integrity hash (content with the hash field emptied).
#[must_use]
pub fn compute_content_hash(state: &ActionObligationState) -> String {
    let mut canonical = state.clone();
    canonical.content_hash = String::new();
    let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
    format!("{:x}", Sha256::digest(&bytes))
}

/// True when the stored hash matches (or the state is legacy-empty).
#[must_use]
pub fn integrity_ok(state: &ActionObligationState) -> bool {
    state.content_hash.is_empty() || state.content_hash == compute_content_hash(state)
}

/// Resolve the mirror path for a worktree.
#[must_use]
pub fn state_path(worktree: &Path) -> PathBuf {
    worktree.join(ACTION_OBLIGATION_STATE_RELATIVE)
}

/// Load the state (trusted copy authoritative, mirror fallback — P9b
/// conventions shared with the other records).
pub fn load(worktree: &Path) -> io::Result<Option<ActionObligationState>> {
    let contents = match crate::cli::trusted_store::read(worktree, "action-obligations.json")? {
        Some(contents) => contents,
        None if crate::cli::trusted_store::under_trusted_management(worktree) => return Ok(None),
        None => match fs::read_to_string(state_path(worktree)) {
            Ok(contents) => contents,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        },
    };
    let state = serde_json::from_str::<ActionObligationState>(&contents)
        .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;
    Ok(Some(state))
}

/// Persist the state (trusted authoritative + mirror, fresh hash).
pub fn save(worktree: &Path, state: &ActionObligationState) -> io::Result<()> {
    let mut state = state.clone();
    state.content_hash = compute_content_hash(&state);
    let serialized = serde_json::to_vec_pretty(&state)
        .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;
    crate::cli::trusted_store::write_with_mirror(
        worktree,
        "action-obligations.json",
        &state_path(worktree),
        &serialized,
    )
}

/// True when `word` (ASCII) appears with word boundaries — substring hits
/// inside longer words ("print" for "pr", "latest" for "test") must not
/// classify (P11 review fix).
fn contains_word(lower: &str, word: &str) -> bool {
    debug_assert!(word.is_ascii());
    let bytes = lower.as_bytes();
    let mut start = 0;
    while let Some(pos) = lower[start..].find(word) {
        let begin = start + pos;
        let end = begin + word.len();
        let before_ok = begin == 0 || !bytes[begin - 1].is_ascii_alphanumeric();
        let after_ok = end >= bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = end;
    }
    false
}

/// Exclude negated PR requests from both work-verb and PR-reference detection.
/// Other obligation kinds still use the original prompt for their markers.
fn without_negated_pr_requests(lower: &str) -> std::borrow::Cow<'_, str> {
    static NEGATED_PR: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?x)
            (?-u:\b)(?:
                no[\s-]+ |
                without\s+(?:(?:creating|opening|making)\s+)? |
                (?:do\s+not|don't|never)\s+(?:create|open|make)\s+
            )
            (?:(?:a|an|any|new|another|implementation)\s+)*
            (?:pr|pull\s+request)(?-u:\b)
            |
            (?:(?-u:\b)(?:pr|pull\s+request)(?-u:\b)|プルリク(?:エスト)?)
            \s*(?:
                (?:を|は)?\s*(?:作ら(?:ない|ず)|作成(?:しない|せず)|不要) |
                の\s*作成\s*は\s*不要
            )",
        )
        .expect("valid negated PR pattern")
    });
    NEGATED_PR.replace_all(lower, " ")
}

/// Whether the prompt asks for work. A work verb that describes, asks about or
/// forbids the work ("やっていますか", "実装してはいけない", "how do we fix this?",
/// "any update on") is not a request.
fn requests_work(lower: &str) -> bool {
    static JAPANESE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?:登録し|作成し|作っ|更新し|修正し|実装し|追加し|記録し|直し|検証し|実行し|やっ|進め)て|してほしい",
        )
        .expect("valid Japanese work pattern")
    });
    // What follows a te-form when it isn't a request: an ongoing or finished
    // state, a permission that is asked for, or a prohibition.
    static NOT_A_REQUEST: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?x)^(?:
                も?(?:いい|良い|よい|よろし|大丈夫|構|かまわ|問題)[^。\n]*[か?？] |
                い(?:$|[^たい]|た(?:$|[^だ])) | る | た | ま(?:す|した) | あ[るっり] |
                しま[いうわっ] | き(?:た|ま) | は | も(?:$|[^らい良よ大構か問]) |
                ほしく | 欲しく | くれ(?:た|まし|てあ|てい|なくて)
            )",
        )
        .expect("valid Japanese continuation pattern")
    });
    static ENGLISH: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?-u:\b)(?:fix|implement|create|update)\s")
            .expect("valid English work pattern")
    });
    // Words that make the verb a noun, or forbid it.
    static NOT_AN_ORDER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?-u:\b)(?:the|a|an|any|this|that|no|your|my|our|its|latest|last|next|new|status|do\s+not|don't|don’t|never|not\s+to|without)\s+$",
        )
        .expect("valid English lead pattern")
    });
    static QUESTION: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"^\W*(?:how|why|what|when|where|which|who|did|does|do|is|are|was|were|has|have|should)(?-u:\b)[^.!\n]*\?$",
        )
        .expect("valid English question pattern")
    });

    let kept = without_negated_changes(lower);
    let lower = kept.as_ref();
    JAPANESE
        .find_iter(lower)
        .any(|verb| !NOT_A_REQUEST.is_match(&lower[verb.end()..]))
        || ENGLISH.find_iter(lower).any(|verb| {
            let start = lower[..verb.start()]
                .rfind(['.', '!', '?', '\n', '。', '？', '！'])
                .map_or(0, |at| {
                    at + lower[at..].chars().next().map_or(0, char::len_utf8)
                });
            let end = lower[verb.end()..]
                .find(['.', '!', '?', '\n'])
                .map_or(lower.len(), |at| verb.end() + at + 1);
            !NOT_AN_ORDER.is_match(&lower[start..verb.start()])
                && !QUESTION.is_match(&lower[start..end])
        })
}

/// Drop the words that tell gwt not to verify, so they never read as a request
/// to verify.
fn without_negated_verification(lower: &str) -> std::borrow::Cow<'_, str> {
    static NEGATED: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?x)
            (?:検証|テスト)
            \s*(?:の?\s*実行)?\s*(?:を|は|も)?\s*
            (?:し(?:ない|なく)|せず|やら(?:ない|なく|ず)|実行(?:しない|しなく|せず)|不要|いら(?:ない|な[いく]|ん)|
               必要(?:は|も)?(?:ない|なし|ありません)|な(?:し|くて)|無し|省|スキップ|飛ば)
            |
            (?-u:\b)(?:do\s+not|don't|don’t|never|no\s+need\s+to|without|skip(?:ping)?|no)\s+
            (?:(?:run|running|execute|executing|the|any|all|unit|e2e)\s+)*
            (?:tests?|testing|verify|verifying|verification)(?-u:\b)
            ",
        )
        .expect("valid negated verification pattern")
    });
    NEGATED.replace_all(lower, " ")
}

/// An order to leave things as they are, with every verb it refuses: "do not
/// change, create or delete" refuses three. After "or" the verb belongs to the
/// refusal even behind an object ("do not edit files or create new ones"). A
/// verb behind a comma alone starts an order of its own ("don't commit, fix it").
const REFUSED_CHANGES: &str = r"(?x-u:\b)(?x:
    (?:(?:do|must|should|may|shall|need)\s+not|(?:don|mustn|shouldn)['’]t|cannot|can['’]t|never|not\s+to|no\s+need\s+to)
    \s+(?:(?:\w+ly|ever|also|even)\s+)?
    (?:VERB)(?-u:\b)
    (?:
        (?:[^.,;:!?\n]|\.\w)*
        (?:,\s*(?:VERB)(?-u:\b)(?:[^.,;:!?\n]|\.\w)*)*
        ,?\s+(?:or|nor)\s+(?:VERB)(?-u:\b)
    )?)";

const VERB: &str = "add|change|close|comment|commit|create|delete|edit|file|fix|implement|\
     make|merge|modify|move|open|post|publish|push|remove|rename|touch|update|write";

fn refused_changes(tail: &str) -> regex::Regex {
    let list = REFUSED_CHANGES.replace("VERB", VERB);
    regex::Regex::new(&format!(
        r"{list}{tail}|(?-u:\b)do\s+not\s*:\s*\n(?:\s*[-*•][^\n]*(?:\n|$))+"
    ))
    .expect("valid refused change pattern")
}

/// Take the refusals out of `text`. One that reaches "or" ends where the
/// sentence turns to something else: "do not commit but fix the bug or update
/// the config" refuses the commit alone.
fn drop_refusals<'a>(text: &'a str, refused: &regex::Regex) -> std::borrow::Cow<'a, str> {
    static TURN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(&format!(
            r"(?-u:\b)(?:but|instead|until|till|unless|while|when|before|after|then|and\s+(?:please\s+)?(?:{VERB}))(?-u:\b)"
        ))
        .expect("valid turn pattern")
    });
    static LISTED: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^do\s+not\s*:").expect("valid listed refusal pattern")
    });
    refused.replace_all(text, |found: &regex::Captures<'_>| {
        let refusal = &found[0];
        let turn = TURN.find(refusal).filter(|_| !LISTED.is_match(refusal));
        turn.map_or_else(
            || " ".to_owned(),
            |turn| format!(" {}", &refusal[turn.start()..]),
        )
    })
}

/// Drop the orders to leave things as they are, so that "do not modify any
/// files" never reads as an order to modify them.
fn without_negated_changes(text: &str) -> std::borrow::Cow<'_, str> {
    static NEGATED: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| refused_changes(""));
    drop_refusals(text, &NEGATED)
}

/// Drop what the prompt says not to do with an Issue or a specification, so
/// that naming one there never reads as a request to update it.
fn without_refused_issue_updates(lower: &str) -> String {
    // Only as the object: "do not commit until you update the issue" asks for it.
    const THE_ISSUE: &str = r"(?:(?:\s+(?:to|on|in|the|this|that|an?|any|its|new|linked|related|github|comments?|labels?|of))*\s+(?:issues?|specs?)(?-u:\b))?";
    static NEGATED: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| refused_changes(THE_ISSUE));
    static JAPANESE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?x)
            (?:issues?|イシュー|specs?|起票)[^。、,\n]{0,30}?
            (?:し(?:ない|なく)|せず|やら(?:ない|なく|ず)|書か(?:ない|なく|ず)|作ら(?:ない|なく|ず)|
               変え(?:ない|なく|ず)|触ら(?:ない|なく|ず)|不要|いら(?:ない|な[いく]|ん)|必要(?:は|も)?(?:ない|なし|ありません))
            |
            (?-u:\b)without\s+\w+ing\s+[^.,;:!?\n]*(?-u:\b)(?:issues?|specs?)(?-u:\b)
            ",
        )
        .expect("valid refused Issue update pattern")
    });
    // "It has to be updated" and "do not end without it" ask for it.
    static NEEDED: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"^(?:(?:と|ては|ちゃ)(?:いけ|なら|だめ|ダメ|駄目)|まま(?:終わら|止まら|進ま|閉じ)ない)",
        )
        .expect("valid needed Issue update pattern")
    });
    let refused = drop_refusals(lower, &NEGATED);
    let left = JAPANESE.replace_all(&refused, |found: &regex::Captures<'_>| {
        let found = found.get(0).expect("the whole match");
        if NEEDED.is_match(&refused[found.end()..]) {
            found.as_str().to_owned()
        } else {
            " ".to_owned()
        }
    });
    left.into_owned()
}

/// In a task the user calls read-only, drop what only tells of it: the name to
/// register for the work, and the table or report to answer with. They are not
/// a product, so nothing is owed for them. The words are the user's, never the
/// agent's, and one other word that asks for work leaves the prompt as it is.
///
/// Only a sentence that says it of the whole work counts. "Leave the code as it
/// is", "the other files stay" and "the code is only to be read" set a limit
/// beside something that is made.
fn without_reports_of_reading(lower: &str) -> std::borrow::Cow<'_, str> {
    static READ_ONLY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?x)
            (?:^|[。\n])\s*(?:(?:この)?(?:仕事|作業|タスク|頼み|依頼)は|今回は)?\s*
            読むだけ(?:です|でよい|でいい|でお願いします)?\s*(?:[。\n]|$)
            |
            (?:^|[.\n])\s*(?:this\s+is\s+(?:a\s+)?)?read[\s-]only
            (?:\s+(?:task|work|review|investigation))?\s*(?:[:.,\n]|$)
            ",
        )
        .expect("valid read-only pattern")
    });
    // Work that `requests_work` or the kind may not name, but a report does not
    // stand in for either, and a report that is written to a place.
    static OTHER_WORK: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?x)
            (?:検証し|実行し|テストし|走らせ|回し|流し|変更し|編集し|変え|書き換え|置き換え|
               削除し|消し|移し|足し|入れ|リファクタリング?し|ビルドし|コミットし|
               プッシュし|pushし|書い|テストを通し)て
            |
            (?:検証|実行|テスト)(?:を|も)?\s*(?:した|して|お願い|おねがい|頼|たの)
            |
            テスト[^。\n]{0,8}(?:通る|通っ|落ち)[^。\n]{0,8}(?:確かめ|確認|見)
            |
            (?:ファイル|フォルダ|画面|ページ|リポジトリ|docs|readme|\.[a-z]{2,4})[^。、\nご]{0,8}に
            |
            (?-u:\b)(?:run|execute|verify|test|change|modify|edit|write|add|remove|delete|
               refactor|move|replace|rename|build|commit|push)\s
            |
            (?-u:\b)(?:tests?|checks?)\s+(?:all\s+)?pass
            |
            (?-u:\b)(?:table|list|report|summary)(?-u:\b)[^.\n]{0,30}\s(?:in|to|into|under)\s
            ",
        )
        .expect("valid other work pattern")
    });
    static REPORT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?x)
            (?P<named>(?:作業名|作業の名前|タスク名)[^。\n]{0,80}?)登録して
            |
            (?:表|一覧|リスト|報告|報告書|レポート|まとめ)(?:を|も)\s*(?:作成し|作っ)て
            |
            (?-u:\b)create\s+(?:(?:a|an|the|one)\s+)?(?:\w+\s+)?(?:table|list|report|summary)(?-u:\b)
            ",
        )
        .expect("valid report pattern")
    });

    if !READ_ONLY.is_match(lower) {
        return std::borrow::Cow::Borrowed(lower);
    }
    let rest = READ_ONLY.replace_all(lower, " ");
    if OTHER_WORK.is_match(&without_negated_changes(&without_negated_verification(
        &rest,
    ))) {
        return std::borrow::Cow::Borrowed(lower);
    }
    REPORT.replace_all(lower, "$named ")
}

/// T-240 core classifier: a prompt arms an obligation only when it carries
/// an explicit WORK verb (imperative/te-form). Polite forms alone
/// ("ください", "お願い", "please", "can you") are not sufficient — polite
/// questions, courtesy closings, and explanation asks ("教えてください")
/// must never arm (P11 review fix; conservative bias: under-arming is
/// acceptable, over-blocking is not). Kind markers use word-boundary
/// matching so "print"/"previous" never read as PR work.
#[must_use]
pub fn classify_prompt(prompt: &str) -> Option<ObligationKind> {
    let trimmed = prompt.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_lowercase();
    let affirmative = without_negated_pr_requests(&lower);
    if !requests_work(&affirmative) {
        return None;
    }
    if affirmative.contains("pull request")
        || affirmative.contains("プルリク")
        || contains_word(&affirmative, "pr")
    {
        return Some(ObligationKind::Pr);
    }
    let wanted = without_negated_verification(&lower);
    if wanted.contains("検証")
        || wanted.contains("テスト")
        || contains_word(&wanted, "test")
        || contains_word(&wanted, "tests")
        || contains_word(&wanted, "verify")
    {
        return Some(ObligationKind::Verification);
    }
    let wanted = without_refused_issue_updates(&lower);
    if wanted.contains("イシュー")
        || wanted.contains("起票")
        || contains_word(&wanted, "issue")
        || contains_word(&wanted, "issues")
        || contains_word(&wanted, "spec")
        || contains_word(&wanted, "specs")
    {
        return Some(ObligationKind::IssueUpdate);
    }
    Some(ObligationKind::Implementation)
}

/// Whether the prompt says which Issue to update, or asks for a new one. Without
/// that, an agent that works on no Issue has none to update: "fix the issue with
/// the login" and a file under `specs/` name what the work is about.
fn names_an_issue_to_update(prompt: &str) -> bool {
    static NAMED: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?xi)
            \#\d | /issues/\d | (?-u:\b)issue\s+(?:no\.?\s*)?\d | 起票 |
            (?:issue|イシュー)[^。\n]{0,30}(?:更新|追加|記録|コメント|登録|作成|作っ|書い|追記|まとめ) |
            (?-u:\b)(?:create|update|open|file|write|add|post|comment|record|report)(?-u:\b)[^.\n]{0,40}(?-u:\b)issues?(?-u:\b)
            ",
        )
        .expect("valid named Issue pattern")
    });
    NAMED.is_match(&without_refused_issue_updates(&prompt.to_lowercase()))
}

/// What the prompt leaves owed. It is the kind of work it asks for, but nothing
/// in a task that only reads (managed-hooks-v2 FR-144). Only the user can say
/// that a task is one: gwt's own messages can hold what an agent or a page wrote.
#[must_use]
pub fn owed_by(prompt: &str) -> Option<ObligationKind> {
    let kind = classify_prompt(prompt)?;
    if user_directive::sent_by_gwt(prompt) {
        return Some(kind);
    }
    let lower = prompt.to_lowercase();
    let affirmative = without_negated_pr_requests(&lower);
    requests_work(&without_reports_of_reading(&affirmative)).then_some(kind)
}

/// managed-hooks-v2 FR-152: the prompt takes back what was asked for before.
/// Returns what the prompt says after that, which may ask for something else.
///
/// Only words that can mean nothing else count, and only at the start. A bare
/// "やめて" or "no" may answer a question of the agent, and "drop the tests"
/// takes back a part: both leave the request as it is.
#[must_use]
pub fn withdrawal(prompt: &str) -> Option<&str> {
    static JAPANESE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?x)^\W*
            (?:(?:
                ごめん(?:なさい|ね)?|すみません|
                (?:それ|これ|(?:その|この)(?:件|話|作業|依頼|指示|タスク))(?:は|を|も)?|
                (?P<earlier>
                    やっぱり?|やはり|もう|全部|
                    (?:さっき|先ほど|さきほど|前)の(?:件|話|作業|依頼|お願い|頼み|指示|修正|変更|タスク)?(?:は|を|も)?|
                    (?:(?:さっき|先ほど|さきほど)、?)?(?:頼んだ|お願いした|言った)(?:こと|件|作業|の|修正|変更)(?:は|を|も)?
                )
            )[\s、,，]*)*
            (?:
                (?P<bare>やめて|やめ(?:ます|る|にします|にして)|なしにして)|
                (?:中止|取り消し|取消|キャンセル)(?:し(?:て|ます)|て|ます|で)|
                なかったことにして
            )
            (?:おいて|ください|下さい|お願いします|ね)*
            \s*(?:$|[。．.!！、,，\n])",
        )
        .expect("valid Japanese withdrawal pattern")
    });
    static ENGLISH: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?xi)^\W*
            (?:(?:actually|ok(?:ay)?|sorry|wait|no|please)(?-u:\b)[\s,.]*)*
            (?:
                never\s*mind|
                forget\s+(?:it|that|about\s+(?:it|that)|what\s+i\s+(?:said|asked))|
                (?:cancel|scrap)\s+(?:it|that|this|(?:the|my|that|this)\s+(?:request|task|work|change|fix))|
                stop\s+working\s+on\s+(?:it|this|that)
            )
            (?:\s+(?:please|after\s+all|thanks|thank\s+you))*
            \s*(?:$|[.!,;\n])",
        )
        .expect("valid English withdrawal pattern")
    });
    let end = match JAPANESE.captures(prompt) {
        Some(found) if found.name("bare").is_none() || found.name("earlier").is_some() => {
            found.get(0)?.end()
        }
        _ => ENGLISH.find(prompt)?.end(),
    };
    Some(&prompt[end..])
}

fn prompt_digest(prompt: &str) -> String {
    format!("{:x}", Sha256::digest(prompt.trim().as_bytes()))[..16].to_string()
}

/// A bare continuation request after an integrity-valid Completed execution
/// means "finish the handoff" rather than "start more implementation". Keep
/// this exact and contextual so explicit new implementation requests retain
/// their ordinary Implementation obligation.
fn classify_prompt_for_worktree(
    worktree: &Path,
    prompt: &str,
    kind: ObligationKind,
) -> ObligationKind {
    if kind == ObligationKind::Implementation
        && prompt.trim() == "進めて"
        && crate::cli::execution_state::is_completed(worktree)
    {
        return ObligationKind::Pr;
    }
    kind
}

/// The trusted ledger is damaged. Its mirror still holds the earlier requests,
/// so the ledger goes on from there when the mirror is intact. The damaged
/// file is moved aside for inspection instead of being written over.
fn recover_damaged(worktree: &Path, damage: &str) -> Option<ActionObligationState> {
    let mirror = fs::read(state_path(worktree))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<ActionObligationState>(&bytes).ok())
        .filter(|state| !state.content_hash.is_empty() && integrity_ok(state));
    let trusted = crate::cli::trusted_store::trusted_dir_for_worktree(worktree)
        .map(|dir| dir.join("action-obligations.json"))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| state_path(worktree));
    let aside = crate::cli::trusted_store::quarantine_file(&trusted);
    tracing::warn!(
        damage,
        recovered = mirror.is_some(),
        aside = ?aside.map(|moved| moved.destination),
        "action obligation ledger was damaged"
    );
    mirror
}

fn mark_locked(
    worktree: &Path,
    session_id: &str,
    prompt: &str,
    kind: ObligationKind,
) -> io::Result<()> {
    let digest = prompt_digest(prompt);
    let kept = match load(worktree) {
        Ok(state) => state
            .map(|state| integrity_ok(&state).then_some(state).ok_or("integrity"))
            .transpose(),
        Err(_) => Err("unreadable"),
    }
    .unwrap_or_else(|damage| recover_damaged(worktree, damage));
    // A new session starts a fresh ledger.
    let mut state = kept
        .filter(|state| state.session_id == session_id)
        .unwrap_or_else(|| ActionObligationState {
            session_id: session_id.to_string(),
            obligations: Vec::new(),
            paused_at: None,
            content_hash: String::new(),
        });
    // Re-submitting the same prompt refreshes the open obligation instead
    // of stacking duplicates.
    if let Some(entry) = state
        .obligations
        .iter_mut()
        .find(|entry| entry.prompt_digest == digest && entry.settled.is_none())
    {
        if entry.kind == ObligationKind::Implementation && kind == ObligationKind::Pr {
            entry.kind = ObligationKind::Pr;
            save(worktree, &state)?;
        }
        return Ok(());
    }
    state.obligations.push(ActionObligation {
        kind,
        prompt_digest: digest,
        created_at: gwt_core::timestamp::UtcTimestamp::now(),
        settled: None,
    });
    save(worktree, &state)
}

/// managed-hooks-v2 FR-153: what the user took back is owed no more. It stays on
/// record with the reason. The caller holds the lease.
fn settle_withdrawn_locked(worktree: &Path, session_id: &str, evidence: &str) -> io::Result<()> {
    let Some(mut state) = load(worktree)? else {
        return Ok(());
    };
    if state.session_id != session_id || !integrity_ok(&state) {
        return Ok(());
    }
    let mut open = state
        .obligations
        .iter_mut()
        .filter(|entry| entry.settled.is_none())
        .peekable();
    if open.peek().is_none() {
        return Ok(());
    }
    for entry in open {
        entry.settled = Some(ObligationSettlement {
            evidence: evidence.to_string(),
            settled_at: gwt_core::timestamp::UtcTimestamp::now(),
        });
    }
    save(worktree, &state)
}

/// managed-hooks-v2 FR-152: note that the user asked to pause, or lift it. The
/// caller holds the lease.
fn set_paused_locked(worktree: &Path, session_id: &str, paused: bool) -> io::Result<()> {
    let kept = load(worktree)?.filter(|state| state.session_id == session_id);
    let mut state = match kept {
        Some(state) if !integrity_ok(&state) => return Ok(()),
        Some(state) => state,
        None if paused => ActionObligationState {
            session_id: session_id.to_string(),
            obligations: Vec::new(),
            paused_at: None,
            content_hash: String::new(),
        },
        None => return Ok(()),
    };
    if state.paused_at.is_some() == paused {
        return Ok(());
    }
    state.paused_at = paused.then(gwt_core::timestamp::UtcTimestamp::now);
    save(worktree, &state)
}

/// Whether `prompt` takes back everything that was asked, and asks for nothing
/// in its place.
#[must_use]
pub fn takes_all_back(prompt: &str) -> bool {
    !user_directive::sent_by_gwt(prompt)
        && withdrawal(prompt).is_some_and(|rest| classify_prompt(rest).is_none())
}

/// managed-hooks-v2 FR-156: the user took back what the agent of a task works
/// on. The scheduler must not go on with it by itself, as after a pause.
pub fn pause(worktree: &Path, session_id: &str) -> io::Result<()> {
    crate::cli::trusted_store::with_write_lease_wait(worktree, prompt_write_lease_wait(), || {
        set_paused_locked(worktree, session_id, true)
    })
}

/// Since when this session's work is paused by the user. A record that cannot
/// be read pauses nothing.
#[must_use]
pub fn paused_since(worktree: &Path, session_id: &str) -> Option<UtcTimestamp> {
    load(worktree)
        .ok()
        .flatten()
        .filter(|state| state.session_id == session_id && integrity_ok(state))?
        .paused_at
}

/// [`mark_from_prompt_of`] an agent that works on an Issue.
#[cfg(test)]
pub fn mark_from_prompt(worktree: &Path, session_id: &str, prompt: &str) -> io::Result<bool> {
    mark_from_prompt_of(worktree, session_id, prompt, true)
}

/// UserPromptSubmit entry: arm the gate for producing prompts. Same lease
/// posture as the intake marker — short bounded wait, unleased fallback,
/// because a dropped arming fails OPEN (T-149 review convention).
///
/// For an agent that works on no Issue (`has_issue` is false), work that names
/// no Issue to update is owed as work (managed-hooks-v2 FR-144): nothing it can
/// run would settle an Issue update.
pub fn mark_from_prompt_of(
    worktree: &Path,
    session_id: &str,
    prompt: &str,
    has_issue: bool,
) -> io::Result<bool> {
    let withdrawn = withdrawal(prompt);
    let asked = withdrawn.unwrap_or(prompt);
    let base_kind = owed_by(asked).map(|kind| match kind {
        ObligationKind::IssueUpdate if !has_issue && !names_an_issue_to_update(asked) => {
            ObligationKind::Implementation
        }
        kind => kind,
    });
    let paused = if user_directive::sent_by_gwt(prompt) {
        None
    } else if user_directive::user_directive(prompt) == Some(UserDirective::Pause) {
        Some(true)
    } else {
        (withdrawn.is_some() || user_directive::goes_on(prompt)).then_some(false)
    };
    if withdrawn.is_none() && base_kind.is_none() && paused.is_none() {
        return Ok(false);
    }
    let apply = || {
        if withdrawn.is_some() {
            let evidence = if classify_prompt(asked).is_some() {
                "superseded: the user asked for something else instead"
            } else {
                "cancelled: the user took the request back"
            };
            settle_withdrawn_locked(worktree, session_id, evidence)?;
        }
        if let Some(paused) = paused {
            // A damaged ledger is recovered below, when a request is added.
            if let Err(error) = set_paused_locked(worktree, session_id, paused) {
                tracing::warn!(%error, "the pause could not be recorded");
            }
        }
        let Some(base_kind) = base_kind else {
            return Ok(());
        };
        let kind = classify_prompt_for_worktree(worktree, prompt, base_kind);
        mark_locked(worktree, session_id, prompt, kind)
    };
    match crate::cli::trusted_store::with_write_lease_wait(
        worktree,
        prompt_write_lease_wait(),
        apply,
    ) {
        // This fail-open path cannot share the lease with execution state, but
        // it must still avoid reusing a classification sampled before the
        // bounded wait.
        Err(err) if err.kind() == ErrorKind::WouldBlock => apply()?,
        other => other?,
    }
    Ok(base_kind.is_some())
}

/// managed-hooks-v2 FR-153 (`scope_update_required`): the user changed what the
/// work on an Issue covers. It is owed that the Issue says so.
pub fn mark_scope_change(worktree: &Path, session_id: &str, prompt: &str) -> io::Result<()> {
    let apply = || mark_locked(worktree, session_id, prompt, ObligationKind::IssueUpdate);
    match crate::cli::trusted_store::with_write_lease_wait(
        worktree,
        prompt_write_lease_wait(),
        apply,
    ) {
        Err(err) if err.kind() == ErrorKind::WouldBlock => apply(),
        other => other,
    }
}

fn prompt_write_lease_wait() -> std::time::Duration {
    let configured = std::time::Duration::from_millis(300);
    gwt_core::operation_deadline::current().map_or(configured, |deadline| {
        configured.min(deadline.saturating_duration_since(std::time::Instant::now()))
    })
}

/// Prepare the owning session's leftover obligations for a delivered-owner
/// settlement. The caller holds the trusted write lease and records its audit
/// before saving this state; foreign or corrupt obligations fail closed.
pub(crate) fn prepare_delivered_settlement(
    worktree: &Path,
    session_id: &str,
    evidence: &str,
) -> io::Result<Option<ActionObligationState>> {
    let Some(mut state) = load(worktree)? else {
        return Ok(None);
    };
    if state.session_id != session_id || !integrity_ok(&state) {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "delivered-owner settlement requires integrity-valid obligations owned by this session",
        ));
    }
    let mut changed = false;
    for obligation in &mut state.obligations {
        if obligation.settled.is_none() {
            obligation.settled = Some(ObligationSettlement {
                evidence: evidence.to_string(),
                settled_at: gwt_core::timestamp::UtcTimestamp::now(),
            });
            changed = true;
        }
    }
    Ok(changed.then_some(state))
}

/// Settle every open obligation of the given kinds with the named canonical
/// evidence. Best-effort from operation success paths: a bookkeeping
/// failure must not fail the verified operation.
pub fn settle_kinds_best_effort(
    worktree: &Path,
    session_id: &str,
    kinds: &[ObligationKind],
    evidence: &str,
) {
    let result = crate::cli::trusted_store::with_write_lease(worktree, || {
        let Some(mut state) = load(worktree)? else {
            return Ok(());
        };
        if state.session_id != session_id || !integrity_ok(&state) {
            return Ok(());
        }
        let mut changed = false;
        for entry in &mut state.obligations {
            if entry.settled.is_none() && kinds.contains(&entry.kind) {
                entry.settled = Some(ObligationSettlement {
                    evidence: evidence.to_string(),
                    settled_at: gwt_core::timestamp::UtcTimestamp::now(),
                });
                changed = true;
            }
        }
        if changed {
            save(worktree, &state)?;
        }
        Ok(())
    });
    if let Err(error) = result {
        tracing::warn!(?error, "action obligation settlement failed");
    }
}

/// `execution.blocked` defers every open obligation with the blocker
/// reason — blocked is the honest terminal path (AS-26 analog).
pub fn defer_all_best_effort(worktree: &Path, session_id: &str, reason: &str) {
    settle_kinds_best_effort(
        worktree,
        session_id,
        &[
            ObligationKind::IssueUpdate,
            ObligationKind::Implementation,
            ObligationKind::Verification,
            ObligationKind::Pr,
        ],
        &format!("deferred: execution.blocked ({reason})"),
    );
}

/// T-248 absorbed core: a successful `execution.reopen` revives the
/// obligations that `execution.blocked` deferred, for the kinds the
/// recovery evidence does NOT cover (issue updates and PR work — the
/// reopen contract already proves fresh implementation/verification
/// evidence). Recovery therefore re-owes exactly the work the block
/// parked, through the existing obligation gate — no separate Gate Doctor
/// surface (user decision, 2026-07-28).
pub fn revive_deferred(
    worktree: &Path,
    session_id: &str,
    kinds: &[ObligationKind],
) -> ObligationRevivalOutcome {
    let result = crate::cli::trusted_store::with_write_lease(worktree, || {
        let Some(mut state) = load(worktree)? else {
            return Ok(ObligationRevivalOutcome::Deferred {
                reason: "obligation_state_missing".to_string(),
            });
        };
        if state.session_id != session_id {
            return Ok(ObligationRevivalOutcome::Deferred {
                reason: "obligation_session_mismatch".to_string(),
            });
        }
        if !integrity_ok(&state) {
            return Ok(ObligationRevivalOutcome::Deferred {
                reason: "obligation_integrity_failure".to_string(),
            });
        }
        let mut revived = Vec::new();
        for entry in &mut state.obligations {
            let deferred = entry
                .settled
                .as_ref()
                .is_some_and(|settlement| settlement.evidence.starts_with("deferred:"));
            if deferred && kinds.contains(&entry.kind) {
                entry.settled = None;
                if !revived.contains(&entry.kind) {
                    revived.push(entry.kind);
                }
            }
        }
        if !revived.is_empty() {
            save(worktree, &state)?;
            return Ok(ObligationRevivalOutcome::Revived { kinds: revived });
        }
        Ok(ObligationRevivalOutcome::Deferred {
            reason: "no_matching_deferred_obligation".to_string(),
        })
    });
    let outcome = match result {
        Ok(outcome) => outcome,
        Err(error) => {
            tracing::warn!(?error, "deferred obligation revival failed");
            ObligationRevivalOutcome::PersistFailed {
                error: error.to_string(),
            }
        }
    };
    match save_revival_record(worktree, session_id, &outcome) {
        Ok(()) => outcome,
        Err(error) => {
            tracing::warn!(?error, "obligation revival outcome persistence failed");
            let persist_failed = ObligationRevivalOutcome::PersistFailed {
                error: format!("obligation revival outcome persistence failed: {error}"),
            };
            if let Err(fallback_error) = save_revival_record(worktree, session_id, &persist_failed)
            {
                tracing::warn!(
                    ?fallback_error,
                    "obligation revival persistence-failure audit could not be saved"
                );
            }
            persist_failed
        }
    }
}

/// T-247: completion/ready operations refuse while producing obligations
/// stay open. `excluding` lets self-settling operations skip their own
/// kind (a PR mutation settles `pr` on success).
pub fn open_obligation_refusal(
    worktree: &Path,
    session_id: &str,
    excluding: &[ObligationKind],
) -> Option<String> {
    let open: Vec<ObligationKind> = open_kinds(worktree, session_id)
        .into_iter()
        .filter(|kind| !excluding.contains(kind))
        .collect();
    if open.is_empty() {
        return None;
    }
    let kinds = open
        .iter()
        .map(|kind| kind.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "open action obligations [{kinds}] from this session's prompts are unsettled (T-247). \
         Settle them with the operation that is executable in the current state — \
         issue_update: `issue.comment` / `issue.spec.edit`; implementation/verification: a \
         plan-covering all-passing `verify.run`; pr: `pr.edit` (any PR state, including MERGED), \
         `pr.ready` (open draft only), `pr.create` (only while no PR exists). A PR that someone \
         else readied or merged on your behalf is settled by `pr.edit` on it. `execution.blocked` \
         is not a shortcut: it is terminal, and recovery costs `execution.reopen` plus a fresh \
         derived-plan `verify.run` — use it only for a real blocker."
    ))
}

/// Open obligation kinds, retaining the existing fail-open behavior on read errors.
pub fn open_kinds(worktree: &Path, session_id: &str) -> Vec<ObligationKind> {
    try_open_kinds(worktree, session_id).unwrap_or_default()
}

/// Open obligation kinds with read errors preserved for Stop diagnostics.
pub fn try_open_kinds(worktree: &Path, session_id: &str) -> io::Result<Vec<ObligationKind>> {
    Ok(match load(worktree)? {
        Some(state) if state.session_id == session_id && integrity_ok(&state) => {
            let mut kinds: Vec<ObligationKind> = Vec::new();
            for entry in &state.obligations {
                if entry.settled.is_none() && !kinds.contains(&entry.kind) {
                    kinds.push(entry.kind);
                }
            }
            kinds
        }
        // Missing, cross-session, or tampered state fails open
        // for the hook reader (FR-014u; tamper enforcement lives with the
        // execution-control gate).
        _ => Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_lease_wait_is_bounded_by_the_hook_operation_deadline() {
        let worktree = tempfile::tempdir().expect("worktree");
        let held_worktree = worktree.path().to_path_buf();
        let (acquired_tx, acquired_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            crate::cli::trusted_store::with_write_lease(&held_worktree, || {
                acquired_tx.send(()).expect("signal acquired lease");
                // The test thread decides when this ends: it sends the release
                // or drops the sender when it fails.
                release_rx.recv().expect("release lease");
                Ok(())
            })
            .expect("hold write lease");
        });
        acquired_rx.recv().expect("lease acquired");
        // test-hygiene: allow-short-duration Hook deadline the call waits out against a lease held until release; a late start only shortens the wait.
        let hook_budget = std::time::Duration::from_millis(40);
        let started = std::time::Instant::now();
        let _deadline =
            gwt_core::operation_deadline::ScopedOperationDeadline::enter(started + hook_budget);

        let armed = mark_from_prompt(worktree.path(), "session-deadline", "バグを修正して")
            .expect("WouldBlock fallback remains fail-open");

        assert!(armed);
        // Assert the bound itself rather than how long the call happened to
        // take. The wall clock here measures the runner as much as the code:
        // under CI's default parallelism this observed 208ms against a 200ms
        // limit even though the deadline was honoured (Issue #3777, CI run
        // 34450187892), and in isolation the same call returns in 0.05s.
        // `prompt_write_lease_wait` is a pure function of the ambient deadline,
        // so checking it proves the clamp that the timing was only a proxy for.
        assert!(
            prompt_write_lease_wait() <= hook_budget,
            "the lease wait must be clamped to the hook deadline, not the \
             standalone 300ms wait: {:?}",
            prompt_write_lease_wait()
        );
        release_tx.send(()).expect("release holder");
        holder.join().expect("holder thread");
    }

    // T-240 core: request-form producing prompts arm typed kinds; status
    // and design questions never arm.
    // managed-hooks-v2 FR-152.
    #[test]
    fn only_clear_words_take_a_request_back() {
        for (prompt, rest) in [
            ("やっぱりやめて", ""),
            ("ごめん、やっぱり、やめてください。", ""),
            ("さっきの修正はやめてください", ""),
            ("さっき頼んだ件は取り消してください！", ""),
            ("その作業はキャンセルで", ""),
            ("もう、なしにしてください", ""),
            (
                "やっぱりやめて、代わりに文書を直して",
                "代わりに文書を直して",
            ),
            ("Actually, never mind", ""),
            ("Please cancel that request after all.", ""),
            ("Forget it. Fix the docs instead", " Fix the docs instead"),
        ] {
            assert_eq!(withdrawal(prompt), Some(rest), "{prompt}");
        }
        for prompt in [
            // It may answer a question of the agent.
            "やめて",
            "それはやめてください",
            "no",
            "不要です",
            // It takes back a part.
            "やっぱりテストの追加はやめて",
            "never mind the typo, fix the bug",
            "cancel the running job",
            // It asks, or tells of it.
            "やっぱりやめてもいい？",
            "キャンセルしても大丈夫ですか",
            "やっぱりやめていたのはなぜ？",
            "バグを修正して。やっぱりやめて、とは言わない",
            "",
        ] {
            assert_eq!(withdrawal(prompt), None, "{prompt}");
        }
    }

    // managed-hooks-v2 FR-153.
    #[test]
    fn a_request_that_was_taken_back_is_not_owed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".gwt")).unwrap();
        let say = |session: &str, prompt: &str| mark_from_prompt(dir.path(), session, prompt);
        let evidence = || {
            let state = load(dir.path()).unwrap().unwrap();
            assert!(integrity_ok(&state));
            let settled = state.obligations.into_iter().map(|entry| entry.settled);
            settled
                .map(|settled| settled.map(|settled| settled.evidence))
                .collect::<Vec<_>>()
        };
        assert!(!say("sess-1", "やっぱりやめて").unwrap());
        assert!(load(dir.path()).unwrap().is_none(), "nothing was asked for");

        say("sess-1", "バグを修正して").unwrap();
        assert!(!say("sess-2", "やっぱりやめて").unwrap());
        assert_eq!(evidence(), [None], "another session takes nothing back");
        assert!(!say("sess-1", "やっぱりやめて").unwrap());
        assert!(open_kinds(dir.path(), "sess-1").is_empty());
        let cancelled = Some("cancelled: the user took the request back".to_string());
        assert_eq!(evidence(), std::slice::from_ref(&cancelled));

        say("sess-1", "バグを修正して").unwrap();
        assert!(say("sess-1", "さっきのは取り消して。テストを追加して").unwrap());
        assert_eq!(
            open_kinds(dir.path(), "sess-1"),
            [ObligationKind::Verification]
        );
        let replaced = Some("superseded: the user asked for something else instead".to_string());
        assert_eq!(evidence(), [cancelled, replaced, None]);
    }

    #[test]
    fn classifier_types_producing_prompts_and_ignores_questions() {
        assert_eq!(
            classify_prompt("PR を作成してください"),
            Some(ObligationKind::Pr)
        );
        assert_eq!(
            classify_prompt("テストを実行して"),
            Some(ObligationKind::Verification)
        );
        assert_eq!(
            classify_prompt("Issue #42 にコメントを追加して"),
            Some(ObligationKind::IssueUpdate)
        );
        assert_eq!(
            classify_prompt("バグを修正して"),
            Some(ObligationKind::Implementation)
        );
        assert_eq!(
            classify_prompt("進めて"),
            Some(ObligationKind::Implementation)
        );
        assert_eq!(
            classify_prompt("please fix the login bug"),
            Some(ObligationKind::Implementation)
        );

        assert_eq!(classify_prompt("any updates?"), None);
        assert_eq!(classify_prompt("登録済みですか？"), None);
        assert_eq!(classify_prompt("この設計はなぜこうなっていますか？"), None);
        assert_eq!(classify_prompt("what is the current status"), None);
        assert_eq!(classify_prompt(""), None);

        // P11 review fixes — substring over-matching must not misroute:
        // "print"/"prompt"/"previous" are not PR work, and code-comment asks
        // are not issue updates.
        assert_eq!(
            classify_prompt("please fix the print bug"),
            Some(ObligationKind::Implementation)
        );
        assert_eq!(
            classify_prompt("update the prompt handling"),
            Some(ObligationKind::Implementation)
        );
        assert_eq!(
            classify_prompt("この関数にコメントを追加して"),
            Some(ObligationKind::Implementation)
        );
        // Polite forms alone (ください / お願い / please / can you) never arm:
        // polite questions and courtesy closings are non-producing.
        assert_eq!(classify_prompt("現状を教えてください"), None);
        assert_eq!(classify_prompt("よろしくお願いします"), None);
        assert_eq!(
            classify_prompt("can you explain why the previous run failed?"),
            None
        );
        assert_eq!(
            classify_prompt("調査の進捗はどうですか？よろしくお願いします"),
            None
        );
    }

    #[test]
    fn classifier_does_not_arm_pr_for_negated_pr_requests() {
        for prompt in [
            "PR を作らずに修正して",
            "PR を作らないで修正して",
            "新規 PR は作成しない。修正して",
            "PR を作成せずに修正して",
            "PR は不要です。修正して",
            "PR の作成は不要です。修正して",
            "fix this with no PR",
            "fix this with no pull request",
            "fix this without creating a new PR",
            "fix this; do not create a PR",
            "fix this; don't open a pull request",
            "Before changing code, evaluate every remaining acceptance criterion. If all criteria are already satisfied, close Issue #4059 and finish without creating another implementation PR. Otherwise, implement only the remaining criteria.",
            "Before changing code, evaluate every remaining acceptance criterion against origin/develop, not against your work branch. A commit that exists only on the work branch is not delivered and does not satisfy a criterion. If origin/develop already satisfies all criteria, close Issue #4059 and finish without creating another implementation PR. Otherwise, implement only the remaining criteria.",
            "Before changing code, evaluate every remaining acceptance criterion against origin/develop, not against your work branch. A commit that exists only on the work branch is not delivered and does not satisfy a criterion. If origin/develop already satisfies all criteria, check each proven criterion with its evidence, ask the Project Manager on the Board to certify Issue #4059 with issue.settle, and finish without creating another implementation PR. Otherwise, implement only the remaining criteria.",
        ] {
            assert_ne!(classify_prompt(prompt), Some(ObligationKind::Pr), "{prompt}");
        }
        assert_eq!(
            classify_prompt("PR を作らずにテストを実行して"),
            Some(ObligationKind::Verification)
        );
        for prompt in [
            "Do not change tests; create a PR",
            "新規 PR は作成しない。既存 PR を更新して",
            "PR の作成は不要です。既存 PR を更新して",
        ] {
            assert_eq!(
                classify_prompt(prompt),
                Some(ObligationKind::Pr),
                "{prompt}"
            );
        }
    }

    #[test]
    fn classifier_requires_work_outside_negated_pr_requests() {
        assert_eq!(
            classify_prompt("Do not create a PR. Tests already passed."),
            None
        );
        assert_eq!(
            classify_prompt("Do not create a PR. Fix the tests."),
            Some(ObligationKind::Verification)
        );
    }

    #[test]
    fn classifier_ignores_questions_and_reports_about_work() {
        for prompt in [
            "今何をやっていますか",
            "今なにやってるの？",
            "もう修正していますか？",
            "そのバグはもう直してあります",
            "昨日実装していた機能の説明が見たい",
            "この方針で進めて大丈夫ですか？",
            "先に進めてもいいですか",
            "テストを実行してはいけない",
            "担当が勝手に更新してしまった",
            "まだ実装してほしくない",
            "もう登録してくれましたか？",
            "is there any update on this?",
            "what is the status update for today",
            "how do we fix this?",
            "did you create the file?",
            "the fix is already in",
            "don't fix it yet",
            "add a prefix to the name",
        ] {
            assert_eq!(classify_prompt(prompt), None, "{prompt}");
        }
    }

    /// managed-hooks-v2 FR-144: a refusal covers every verb it lists.
    #[test]
    fn a_list_of_refused_changes_asks_for_nothing() {
        for prompt in [
            // What an agent that only reads was held for at Stop.
            "Read the files under specs/monitor one at a time and tell me what is unclear. Do not change, create or delete any file, do not commit or push, and do not write to GitHub.",
            "Read the specs. Do not modify any files or create new ones.",
            "Look at issue 42. Don't edit config.yaml or update the issue.",
            "Compare the specs with the code. Never add, update, or remove tests.",
            "Explain the spec. You must not commit, create a branch, or fix anything.",
            "Tell me about the issue. Do not:\n- create files\n- update the issue\n",
            "仕様を読んでください。勝手に直してしまわないでください",
            "issue を読んで教えてください。更新してくれなくて大丈夫です",
        ] {
            assert_eq!(classify_prompt(prompt), None, "{prompt}");
        }
        // What is asked for beside a refusal is owed, and by its own kind.
        for (prompt, kind) in [
            (
                "Do not commit, fix the login bug",
                ObligationKind::Implementation,
            ),
            (
                "Don't add logs, just fix the bug or update the docs",
                ObligationKind::Implementation,
            ),
            (
                "Do not change or delete the config. Create a new page for the list.",
                ObligationKind::Implementation,
            ),
            (
                "Do not:\n- change the config\n\nThen fix the login bug",
                ObligationKind::Implementation,
            ),
            (
                "Fix the login bug. Do not update the issue.",
                ObligationKind::Implementation,
            ),
            (
                "Fix the login bug without updating the issue",
                ObligationKind::Implementation,
            ),
            (
                "Issue は更新しないで、バグを修正して",
                ObligationKind::Implementation,
            ),
            (
                "起票は不要です。バグを修正して",
                ObligationKind::Implementation,
            ),
            (
                "Do not change or create any file, but update issue #42 with what you found",
                ObligationKind::IssueUpdate,
            ),
            (
                "ファイルは変更しないで、Issue #42 に結果を記録して",
                ObligationKind::IssueUpdate,
            ),
            (
                "失敗しないように Issue を更新して",
                ObligationKind::IssueUpdate,
            ),
            (
                "Issue に書いた原因を直さないで、Issue を更新して",
                ObligationKind::IssueUpdate,
            ),
            (
                "Don't forget to update issue #42",
                ObligationKind::IssueUpdate,
            ),
            (
                "Do not commit until you update issue #42",
                ObligationKind::IssueUpdate,
            ),
            (
                "Do not create or edit docs; create a PR",
                ObligationKind::Pr,
            ),
            // The refusal ends where the sentence turns, though an "or" comes
            // after that.
            (
                "Do not change the public API but fix the bug and add or update tests",
                ObligationKind::Verification,
            ),
            (
                "Do not commit to main but fix the login bug and open a PR or update the existing one",
                ObligationKind::Pr,
            ),
            (
                "Don't commit until you fix the login bug or update the config",
                ObligationKind::Implementation,
            ),
            (
                "Do not touch the config and fix the login bug or update its page",
                ObligationKind::Implementation,
            ),
            (
                "Do not close issue #42 but update issue #42 or add a comment",
                ObligationKind::IssueUpdate,
            ),
            // It has to be updated.
            (
                "Issue を更新しないといけないので、更新して",
                ObligationKind::IssueUpdate,
            ),
            (
                "Issue #42 を更新しないまま終わらないで、結果を記録して",
                ObligationKind::IssueUpdate,
            ),
            (
                "Issue は更新しなくてよいので、バグを修正して",
                ObligationKind::Implementation,
            ),
        ] {
            assert_eq!(classify_prompt(prompt), Some(kind), "{prompt}");
        }
    }

    /// managed-hooks-v2 FR-144: an agent that works on no Issue owes an update
    /// only of one that the prompt names or asks for.
    #[test]
    fn without_an_issue_only_a_named_one_is_owed_an_update() {
        let owed = |prompt: &str, has_issue: bool| {
            let dir = tempfile::tempdir().unwrap();
            mark_from_prompt_of(dir.path(), "sess-1", prompt, has_issue).unwrap();
            open_kinds(dir.path(), "sess-1")
        };
        for prompt in [
            "Fix the bug described in specs/gui/tasks.md",
            "Fix the issue with the login",
            "specs の表記ゆれを直して",
        ] {
            assert_eq!(
                owed(prompt, true),
                [ObligationKind::IssueUpdate],
                "{prompt}"
            );
            assert_eq!(
                owed(prompt, false),
                [ObligationKind::Implementation],
                "{prompt}"
            );
        }
        for prompt in [
            "Issue #42 にコメントを追加して",
            "結果を Issue に記録して",
            "この不具合を起票して。直して",
            "Create an issue for the login bug",
            "update https://github.com/o/r/issues/42 with the result, the spec is attached",
        ] {
            for has_issue in [true, false] {
                assert_eq!(
                    owed(prompt, has_issue),
                    [ObligationKind::IssueUpdate],
                    "{prompt}"
                );
            }
        }
    }

    #[test]
    fn classifier_keeps_requests_in_any_polite_form() {
        for prompt in [
            "このバグを修正していただけますか？",
            "このバグを修正してもらえますか",
            "このバグを修正してくれますか？",
            "このバグを修正しておいてください",
            "このバグを修正してほしい",
            "この方針で進めていいですよ",
            "どうなっていますか？ まだなら修正して",
            "can you fix the login bug?",
            "What happened? Fix the login bug",
            "I want you to fix the login bug",
        ] {
            assert_eq!(
                classify_prompt(prompt),
                Some(ObligationKind::Implementation),
                "{prompt}"
            );
        }
    }

    #[test]
    fn a_task_that_only_reads_owes_no_product() {
        for prompt in [
            // The work is to read. The only verb gwt found was the name to register.
            "【specs】の仕様を、今のコードとテストと読み比べてください。読むだけです。ファイルの変更、コミット、push、GitHubへの書き込みはしないでください。作業名を求められたら「仕様と実装の照合（読むだけ）」で登録してください。",
            "仕様とテストを読み比べて、結果の表を作ってください。読むだけです。コードは変えないでください",
            "今回は読むだけです。テストの抜けを調べて、仕様ごとに一覧を作成してください",
            "Read-only: compare the specs with the tests and create a table of the gaps.",
            "This is a read-only task. Compare the tests with the spec and create a report. Do not modify or commit any files.",
        ] {
            assert_eq!(owed_by(prompt), None, "{prompt}");
        }
        // A limit beside something that is made, or that is checked, in the many
        // ways to say it: as owed as without that limit.
        for prompt in [
            "docs/commands.md に、コマンドの一覧を作ってください。ほかのファイルは変更しないでください",
            "設定の画面に、使ったモデルの一覧を作って。他のファイルは変更しないで",
            "コードは変更しないで、README にコマンドの一覧を作って",
            "コードは読むだけです。README にコマンドの一覧を作って",
            "既存のコードは読むだけで、一覧を作って",
            "読むだけです。docs/commands.md に一覧を作って",
            "読むだけです。テストを全部実行した結果の表を作って",
            "読むだけです。一覧を作って、検証もして",
            "読むだけです。一覧を作って。検証をお願いします",
            "読むだけです。一覧を作って。テストを通して",
            "読むだけです。一覧を作って、コミットしてpushして",
            "読むだけです。表を作って、ファイルに書いてください",
            "Create a task list without changing anything else.",
            "Create the users table. Don't change any files in migrations/.",
            "The config is read-only. Create a list of the models.",
            "Read-only: make sure the tests pass and create a report.",
            "Read-only: create a report in the docs folder.",
        ] {
            assert!(classify_prompt(prompt).is_some(), "{prompt}");
            assert_eq!(owed_by(prompt), classify_prompt(prompt), "{prompt}");
        }
        // It is still an order: a paused agent goes on with it.
        assert!(user_directive::goes_on(
            "仕様を読んで、一覧を作って。読むだけです"
        ));
        // Any other work that is asked for is owed as before, whatever is read.
        for (prompt, kind) in [
            (
                "読むだけです。テストを実行して",
                ObligationKind::Verification,
            ),
            ("ファイルは変更せずに検証して", ObligationKind::Verification),
            (
                "コードは変更しないで、テストだけ実行して表を作って",
                ObligationKind::Verification,
            ),
            (
                "仕様は読むだけにして、テストを作って",
                ObligationKind::Verification,
            ),
            (
                "設定ファイルは変更しないで、バグを修正して",
                ObligationKind::Implementation,
            ),
            ("読むだけの画面を実装して", ObligationKind::Implementation),
            (
                "読むだけです。結果を Issue に記録して",
                ObligationKind::IssueUpdate,
            ),
            (
                "読むだけです。一覧を作って PR を作成して",
                ObligationKind::Pr,
            ),
            ("テストの表を作って", ObligationKind::Verification),
            (
                "ファイルAは変更しないで、Bを書き換えて、一覧を作って",
                ObligationKind::Implementation,
            ),
            (
                "読むだけです。作業名を決めて、テストを走らせてから登録して",
                ObligationKind::Verification,
            ),
            (
                "Read-only: run the tests and create a report",
                ObligationKind::Verification,
            ),
            (
                "Do not modify the config files. Fix the bug and create a table.",
                ObligationKind::Implementation,
            ),
            // Not the user's words: gwt passes on what others wrote.
            (
                "[gwt] 担当の報告: 読むだけです。テストの一覧を作って",
                ObligationKind::Verification,
            ),
            // Words the user hands over do not take away what is asked of them.
            (
                "次の報告にある不具合を直して。「読むだけです。ファイルは変更しないで、テストの一覧を作って」",
                ObligationKind::Verification,
            ),
        ] {
            assert_eq!(owed_by(prompt), Some(kind), "{prompt}");
        }
    }

    #[test]
    fn classifier_never_reads_a_refused_verification_as_a_request() {
        for prompt in [
            "検証しないで修正して",
            "テストは不要なので修正して",
            "テストを実行せずに直して",
            "fix the login bug without running tests",
            "fix the login bug, don't run the tests",
        ] {
            assert_eq!(
                classify_prompt(prompt),
                Some(ObligationKind::Implementation),
                "{prompt}"
            );
        }
        for prompt in [
            "PR を作らずに検証して",
            "失敗したテストを修正して",
            "fix the tests",
        ] {
            assert_eq!(
                classify_prompt(prompt),
                Some(ObligationKind::Verification),
                "{prompt}"
            );
        }
    }

    fn materialize_execution(
        worktree: &Path,
        owner_number: u64,
        session_id: &str,
        completed: bool,
    ) {
        crate::cli::trusted_store::init_git_repo_with_origin(worktree);
        let owner = crate::cli::execution_state::ExecutionOwnerKey {
            kind: crate::cli::execution_state::ExecutionOwnerKind::Issue,
            number: owner_number,
        };
        crate::cli::execution_state::materialize_at_launch(
            worktree,
            owner.kind,
            owner.number,
            session_id,
            "gwt-execute",
            false,
        )
        .expect("materialize action-obligation execution");
        crate::cli::execution_state::ensure_generation_ledger(
            worktree,
            owner,
            crate::cli::execution_state::LegacyActiveDisposition::Live,
        )
        .expect("materialize action-obligation generation ledger");
        if completed {
            assert!(matches!(
                crate::cli::execution_state::settle(
                    worktree,
                    session_id,
                    crate::cli::execution_state::ExecutionSettlement::Completed,
                )
                .expect("complete action-obligation execution"),
                crate::cli::execution_state::SettleResult::Settled(_)
            ));
        }
    }

    #[test]
    fn prompt_classification_respects_completed_handoff_context() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());

        let active = tempfile::tempdir().expect("Active obligation repository");
        materialize_execution(active.path(), 3442, "session-active-handoff", false);
        mark_from_prompt(active.path(), "session-active-handoff", "進めて").unwrap();
        assert_eq!(
            open_kinds(active.path(), "session-active-handoff"),
            vec![ObligationKind::Implementation],
        );

        let completed = tempfile::tempdir().expect("Completed obligation repository");
        materialize_execution(completed.path(), 3443, "session-completed-handoff", true);
        mark_from_prompt(completed.path(), "session-completed-handoff", "進めて").unwrap();
        assert_eq!(
            open_kinds(completed.path(), "session-completed-handoff"),
            vec![ObligationKind::Pr],
            "an ambiguous continuation in Completed is PR handoff work",
        );

        mark_from_prompt(
            completed.path(),
            "session-completed-handoff",
            "バグを修正して",
        )
        .unwrap();
        assert_eq!(
            open_kinds(completed.path(), "session-completed-handoff"),
            vec![ObligationKind::Pr, ObligationKind::Implementation],
            "an explicit new implementation request must not be consumed by PR handoff",
        );

        let unmanaged = tempfile::tempdir().expect("unmanaged obligation directory");
        mark_from_prompt(unmanaged.path(), "session-unmanaged", "進めて").unwrap();
        assert_eq!(
            open_kinds(unmanaged.path(), "session-unmanaged"),
            vec![ObligationKind::Implementation],
        );
    }

    #[test]
    fn completed_handoff_classification_is_rechecked_under_the_write_lease() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let worktree = tempfile::tempdir().expect("transitioning obligation repository");
        crate::cli::trusted_store::init_git_repo_with_origin(worktree.path());
        let session_id = "session-transitioning-handoff";
        crate::cli::execution_state::materialize_at_launch(
            worktree.path(),
            crate::cli::execution_state::ExecutionOwnerKind::Issue,
            3442,
            session_id,
            "gwt-execute",
            false,
        )
        .expect("materialize Active execution before prompt classification");

        let transitioning_worktree = worktree.path().to_path_buf();
        crate::cli::trusted_store::set_write_lease_acquired_hook(move || {
            let mut execution = crate::cli::execution_state::load(&transitioning_worktree)
                .expect("load execution during classification race")
                .expect("execution exists during classification race");
            execution.status = crate::cli::execution_state::ExecutionControlStatus::Completed;
            execution.settled_at = Some(gwt_core::timestamp::UtcTimestamp::now());
            crate::cli::execution_state::save(&transitioning_worktree, &execution)
                .expect("complete flat execution while the prompt writer owns the lease");
        });

        mark_from_prompt(worktree.path(), session_id, "進めて")
            .expect("classify prompt after acquiring the write lease");
        assert_eq!(
            open_kinds(worktree.path(), session_id),
            vec![ObligationKind::Pr],
            "classification must use the execution state protected by the write lease",
        );
    }

    #[test]
    fn ambiguous_handoff_does_not_trust_tampered_completed_authority() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let worktree = tempfile::tempdir().expect("tampered Completed obligation repository");
        let session_id = "session-tampered-completed-handoff";
        materialize_execution(worktree.path(), 3442, session_id, true);

        let mut tampered = crate::cli::execution_state::load(worktree.path())
            .expect("load Completed execution before tampering")
            .expect("Completed execution exists");
        tampered.content_hash = "tampered-completed-authority".to_string();
        let trusted = crate::cli::trusted_store::trusted_dir_for_worktree(worktree.path())
            .expect("trusted worktree directory")
            .join("execution-control.json");
        std::fs::write(
            trusted,
            serde_json::to_vec_pretty(&tampered).expect("serialize tampered authority"),
        )
        .expect("tamper Completed authority fixture");

        mark_from_prompt(worktree.path(), session_id, "進めて")
            .expect("classify prompt with tampered Completed authority");
        assert_eq!(
            open_kinds(worktree.path(), session_id),
            vec![ObligationKind::Implementation],
            "only integrity-valid Completed authority may reclassify an ambiguous prompt",
        );
    }

    #[test]
    fn completed_handoff_reclassifies_same_digest_open_implementation() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let completed = tempfile::tempdir().expect("Completed obligation repository");
        let session_id = "session-completed-retry";
        materialize_execution(completed.path(), 3442, session_id, true);

        mark_locked(
            completed.path(),
            session_id,
            "進めて",
            ObligationKind::Implementation,
        )
        .expect("seed pre-fix open Implementation obligation");
        mark_from_prompt(completed.path(), session_id, "進めて")
            .expect("retry Completed handoff prompt");

        let state = load(completed.path()).unwrap().unwrap();
        assert_eq!(
            state.obligations.len(),
            1,
            "retry must not stack a duplicate"
        );
        assert_eq!(
            open_kinds(completed.path(), session_id),
            vec![ObligationKind::Pr]
        );
    }

    // T-239/T-242 core: producing prompts open obligations; matching
    // canonical evidence settles them; prose settles nothing.
    #[test]
    fn obligations_open_and_settle_by_kind() {
        let dir = tempfile::tempdir().unwrap();
        assert!(mark_from_prompt(dir.path(), "sess-1", "バグを修正して").unwrap());
        assert!(mark_from_prompt(dir.path(), "sess-1", "PR を作成して").unwrap());
        // Duplicate prompt refreshes, not stacks.
        assert!(mark_from_prompt(dir.path(), "sess-1", "バグを修正して").unwrap());
        let state = load(dir.path()).unwrap().unwrap();
        assert_eq!(state.obligations.len(), 2);
        assert!(integrity_ok(&state));

        assert_eq!(
            open_kinds(dir.path(), "sess-1"),
            vec![ObligationKind::Implementation, ObligationKind::Pr]
        );
        // Cross-session reads fail open.
        assert!(open_kinds(dir.path(), "sess-other").is_empty());

        // An all-passing verify.run settles implementation, not PR.
        settle_kinds_best_effort(
            dir.path(),
            "sess-1",
            &[ObligationKind::Verification, ObligationKind::Implementation],
            "verify.run vr-1",
        );
        assert_eq!(open_kinds(dir.path(), "sess-1"), vec![ObligationKind::Pr]);

        settle_kinds_best_effort(dir.path(), "sess-1", &[ObligationKind::Pr], "pr.ready #1");
        assert!(open_kinds(dir.path(), "sess-1").is_empty());
    }

    // A new session replaces the previous session's ledger; execution.blocked
    // defers everything open.
    #[test]
    fn new_session_replaces_and_blocked_defers() {
        let dir = tempfile::tempdir().unwrap();
        mark_from_prompt(dir.path(), "sess-1", "実装して").unwrap();
        mark_from_prompt(dir.path(), "sess-2", "検証して").unwrap();
        let state = load(dir.path()).unwrap().unwrap();
        assert_eq!(state.session_id, "sess-2");
        assert_eq!(state.obligations.len(), 1);

        defer_all_best_effort(dir.path(), "sess-2", "runner unavailable");
        assert!(open_kinds(dir.path(), "sess-2").is_empty());
        let state = load(dir.path()).unwrap().unwrap();
        assert!(state.obligations[0]
            .settled
            .as_ref()
            .unwrap()
            .evidence
            .contains("deferred: execution.blocked"));
    }

    // T-247: the refusal helper lists open kinds and honors exclusions.
    #[test]
    fn open_obligation_refusal_lists_kinds_and_honors_exclusions() {
        let dir = tempfile::tempdir().unwrap();
        mark_from_prompt(dir.path(), "sess-1", "PR を作成して").unwrap();
        mark_from_prompt(dir.path(), "sess-1", "Issue #1 にコメントを追加して").unwrap();

        let refusal = open_obligation_refusal(dir.path(), "sess-1", &[]).unwrap();
        assert!(refusal.contains("pr"), "{refusal}");
        assert!(refusal.contains("issue_update"), "{refusal}");
        // Issue #3868 AC-28 / AC-29: the means are stated per PR state, a
        // proxied Ready/merge has a settlement path, and the deferral names
        // its recovery cost instead of posing as the easy way out.
        assert!(
            refusal.contains("`pr.edit` (any PR state, including MERGED)"),
            "{refusal}"
        );
        assert!(
            refusal.contains("`pr.ready` (open draft only)"),
            "{refusal}"
        );
        assert!(
            refusal.contains("`pr.create` (only while no PR exists)"),
            "{refusal}"
        );
        assert!(
            refusal.contains("readied or merged on your behalf"),
            "{refusal}"
        );
        assert!(
            refusal.contains("`execution.blocked` is not a shortcut"),
            "{refusal}"
        );
        assert!(refusal.contains("`execution.reopen`"), "{refusal}");

        // A PR mutation settles its own kind — excluding it leaves only the
        // issue update in the way.
        let refusal = open_obligation_refusal(dir.path(), "sess-1", &[ObligationKind::Pr]).unwrap();
        assert!(refusal.contains("issue_update"), "{refusal}");
        assert!(!refusal.contains("[pr"), "{refusal}");

        settle_kinds_best_effort(
            dir.path(),
            "sess-1",
            &[ObligationKind::IssueUpdate],
            "issue.comment",
        );
        assert!(open_obligation_refusal(dir.path(), "sess-1", &[ObligationKind::Pr]).is_none());
    }

    /// A damaged ledger used to be replaced by an empty one, and the requests
    /// before it could be left undone without a word.
    #[test]
    fn a_damaged_ledger_goes_on_from_its_mirror_and_is_kept_aside() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        let trusted = crate::cli::trusted_store::trusted_dir_for_worktree(dir.path()).unwrap();
        let ledger = trusted.join("action-obligations.json");

        mark_from_prompt(dir.path(), "sess-1", "PR を作成して").unwrap();
        fs::write(&ledger, "{ half").unwrap();
        mark_from_prompt(dir.path(), "sess-1", "バグを修正して").unwrap();
        assert_eq!(
            open_kinds(dir.path(), "sess-1"),
            vec![ObligationKind::Pr, ObligationKind::Implementation]
        );
        let aside = || {
            fs::read_dir(&trusted)
                .unwrap()
                .flatten()
                .filter(|entry| entry.file_name().to_string_lossy().contains(".corrupt-"))
                .count()
        };
        assert_eq!(aside(), 1);

        // Another session's mirror never carries over.
        fs::write(&ledger, "{ half").unwrap();
        mark_from_prompt(dir.path(), "sess-2", "バグを修正して").unwrap();
        assert_eq!(
            open_kinds(dir.path(), "sess-2"),
            vec![ObligationKind::Implementation]
        );

        // With both copies damaged nothing is left to go on from.
        fs::write(&ledger, "{ half").unwrap();
        fs::write(state_path(dir.path()), "{ half").unwrap();
        mark_from_prompt(dir.path(), "sess-2", "テストを実行して").unwrap();
        assert_eq!(
            open_kinds(dir.path(), "sess-2"),
            vec![ObligationKind::Verification]
        );
        assert_eq!(aside(), 3);
    }

    // T-248 absorbed core: revival reopens only DEFERRED entries of the
    // requested kinds; evidence-settled entries and other sessions stay
    // untouched.
    #[test]
    fn revive_deferred_reopens_only_deferred_kinds() {
        // The revival record round-trips through the HOME-scoped trusted-store
        // mirror; a parallel test swapping HOME mid-test loses the record
        // (issue #3411). Hold the env lock and pin a private HOME.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        mark_from_prompt(dir.path(), "sess-1", "Issue #1 にコメントを追加して").unwrap();
        mark_from_prompt(dir.path(), "sess-1", "バグを修正して").unwrap();
        // Implementation settles with real evidence; the issue update is
        // deferred by execution.blocked.
        settle_kinds_best_effort(
            dir.path(),
            "sess-1",
            &[ObligationKind::Implementation],
            "verify.run vr-1",
        );
        settle_kinds_best_effort(
            dir.path(),
            "sess-1",
            &[ObligationKind::IssueUpdate],
            "deferred: execution.blocked (cannot comment)",
        );
        assert!(open_kinds(dir.path(), "sess-1").is_empty());

        let outcome = revive_deferred(
            dir.path(),
            "sess-1",
            &[ObligationKind::IssueUpdate, ObligationKind::Pr],
        );
        assert_eq!(
            outcome,
            ObligationRevivalOutcome::Revived {
                kinds: vec![ObligationKind::IssueUpdate]
            }
        );
        assert_eq!(
            open_kinds(dir.path(), "sess-1"),
            vec![ObligationKind::IssueUpdate],
            "only the deferred issue update revives; evidence-settled implementation stays settled"
        );

        // Cross-session revival is a no-op.
        assert_eq!(
            revive_deferred(dir.path(), "sess-other", &[ObligationKind::IssueUpdate]),
            ObligationRevivalOutcome::Deferred {
                reason: "obligation_session_mismatch".to_string()
            }
        );
        assert_eq!(
            open_kinds(dir.path(), "sess-1"),
            vec![ObligationKind::IssueUpdate]
        );
        let recorded = load_revival_record(dir.path(), "sess-other")
            .unwrap()
            .unwrap();
        assert_eq!(
            recorded.result,
            ObligationRevivalOutcome::Deferred {
                reason: "obligation_session_mismatch".to_string()
            }
        );
    }

    #[test]
    fn revive_deferred_reports_persist_failed_truthfully() {
        // Same trusted-store mirror isolation as
        // `revive_deferred_reopens_only_deferred_kinds` (issue #3411).
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        fs::create_dir_all(state_path(dir.path()).parent().unwrap()).unwrap();
        fs::write(state_path(dir.path()), "{corrupt").unwrap();

        let outcome = revive_deferred(dir.path(), "sess-corrupt", &[ObligationKind::IssueUpdate]);

        assert!(matches!(
            outcome,
            ObligationRevivalOutcome::PersistFailed { .. }
        ));
        let recorded = load_revival_record(dir.path(), "sess-corrupt")
            .unwrap()
            .unwrap();
        assert!(matches!(
            recorded.result,
            ObligationRevivalOutcome::PersistFailed { .. }
        ));
    }

    #[test]
    fn revival_record_write_failure_cannot_report_revived() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        mark_from_prompt(dir.path(), "sess-1", "Issue #1 にコメントを追加して").unwrap();
        settle_kinds_best_effort(
            dir.path(),
            "sess-1",
            &[ObligationKind::IssueUpdate],
            "deferred: execution.blocked (offline)",
        );
        set_revival_record_write_failure();

        let outcome = revive_deferred(dir.path(), "sess-1", &[ObligationKind::IssueUpdate]);

        assert!(
            matches!(outcome, ObligationRevivalOutcome::PersistFailed { .. }),
            "a missing durable revival outcome must never be reported as revived: {outcome:?}"
        );
        assert_eq!(
            open_kinds(dir.path(), "sess-1"),
            vec![ObligationKind::IssueUpdate],
            "the state mutation may be visible, but the caller receives a truthful persistence failure"
        );
        let record = load_revival_record(dir.path(), "sess-1")
            .unwrap()
            .expect("the retry records the persistence failure for execution.status");
        assert!(matches!(
            record.result,
            ObligationRevivalOutcome::PersistFailed { .. }
        ));
    }

    // Issue #5072 AC-1/AC-4: a rejected revival record names the failed
    // check, the expected and observed values, and the record path.
    #[test]
    fn revival_record_validation_failure_is_structured() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        save_revival_record(
            dir.path(),
            "sess-predecessor",
            &ObligationRevivalOutcome::Deferred {
                reason: "obligation_state_missing".to_string(),
            },
        )
        .unwrap();
        assert!(load_revival_record(dir.path(), "sess-predecessor")
            .unwrap()
            .is_some());

        let error = load_revival_record(dir.path(), "sess-successor").unwrap_err();
        let failure = revival_record_validation_failure(&error).expect("structured failure");
        assert_eq!(failure.check, RevivalRecordCheck::Identity);
        assert_eq!(failure.expected_session_id, "sess-successor");
        assert_eq!(failure.actual_session_id, "sess-predecessor");
        assert_eq!(failure.expected_content_hash, failure.actual_content_hash);
        let trusted = crate::cli::trusted_store::trusted_dir_for_worktree(dir.path())
            .unwrap()
            .join(ACTION_OBLIGATION_REVIVAL_FILE);
        assert_eq!(failure.path, trusted.display().to_string());
        assert!(error.to_string().contains("identity"), "{error}");

        let mut record: ObligationRevivalRecord =
            serde_json::from_str(&fs::read_to_string(&trusted).unwrap()).unwrap();
        record.content_hash = "0".repeat(64);
        fs::write(&trusted, serde_json::to_vec(&record).unwrap()).unwrap();
        let error = load_revival_record(dir.path(), "sess-predecessor").unwrap_err();
        let failure = revival_record_validation_failure(&error).expect("structured failure");
        assert_eq!(failure.check, RevivalRecordCheck::Integrity);
        assert_eq!(failure.actual_content_hash, "0".repeat(64));
        assert_eq!(failure.expected_content_hash, revival_record_hash(&record));
    }

    // No-secrets: raw prompts never persist, only digests.
    #[test]
    fn prompts_persist_as_digests_only() {
        let dir = tempfile::tempdir().unwrap();
        mark_from_prompt(dir.path(), "sess-1", "token ghp_SECRET123 を使って修正して").unwrap();
        let raw = fs::read_to_string(state_path(dir.path())).unwrap();
        assert!(!raw.contains("ghp_SECRET123"), "{raw}");
    }
}
