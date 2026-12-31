//! Repo-local coordination storage for a shared board chat timeline.
//!
//! # Naming convention (SPEC-3046 / arch-review M1)
//!
//! Two prefixes coexist in this module by design:
//!
//! - `Board*` is the entry / posting-layer vocabulary: a single message and
//!   its parts ([`BoardEntry`], [`BoardEntryDraft`], [`BoardMention`],
//!   [`BoardOrigin`]) plus the rendered timeline ([`BoardProjection`]).
//! - `Coordination*` is the aggregation-layer vocabulary: the append-only
//!   event log and snapshot that wrap the board plus future coordination
//!   data ([`CoordinationEvent`], [`CoordinationSnapshot`]).
//!
//! New types should pick the prefix matching their layer instead of mixing
//! the two.

mod discussion;
pub use discussion::{
    BoardConclusion, BoardConclusionAct, BoardDisagreement, BoardDiscussionAct,
    BoardDiscussionStore, BoardQuestion, CheckedConclusion, Closing, ConclusionCheck,
    ConclusionState, DisagreementEnding, DiscussionCall, Introduction, PersonQuestion,
    PersonThread, QuestionEnding, DISCUSSION_INDEX_FILE_NAME, DISCUSSION_STORE_VERSION,
    PERSON_QUESTION_REPLIES, STALLED_ROUND_TRIPS,
};

use std::{
    collections::{HashMap, HashSet},
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    board_escalation::{BoardEscalation, BoardEscalationStore, ESCALATIONS_FILE_NAME},
    config::BareProjectConfig,
    paths::gwt_project_dir_for_repo_path,
    timestamp::UtcTimestamp,
    GwtError, Result,
};

pub const COORDINATION_RELATIVE_DIR: &str = ".gwt/coordination";
pub const EVENTS_FILE_NAME: &str = "events.jsonl";
pub const BOARD_PROJECTION_FILE_NAME: &str = "board.latest.json";
pub const EVENTS_MANIFEST_FILE_NAME: &str = "events.manifest.json";
pub const EVENTS_SEGMENTS_DIR_NAME: &str = "events";
pub const HOT_PROJECTION_ENTRY_LIMIT: usize = 500;
// Prompt injection shows at most 20 rows; retain headroom for audience/self
// filtering without spending the deadline decoding the GUI's full hot window.
const PROMPT_BOARD_ENTRY_LIMIT: usize = 64;
pub const EVENT_SEGMENT_MAX_BYTES: u64 = 8 * 1024 * 1024;
const MIGRATION_MARKER_FILE_NAME: &str = ".migration-complete";
const EVENT_MANIFEST_VERSION: u32 = 1;
const EXACT_LEGACY_IMPORT_INFLIGHT_FILE_NAME: &str = "events.exact-import.inflight.jsonl";
const EXACT_LEGACY_IMPORT_JOURNAL_FILE_NAME: &str = "events.exact-import.journal.json";
const EXACT_LEGACY_IMPORT_JOURNAL_VERSION: u32 = 1;

#[cfg(test)]
thread_local! {
    static FAIL_NEXT_EVENT_MANIFEST_WRITE: std::cell::Cell<bool> = const {
        std::cell::Cell::new(false)
    };
    static PROMPT_BOARD_READ_TEST_COUNTERS: std::cell::RefCell<PromptBoardReadTestCounters> =
        const { std::cell::RefCell::new(PromptBoardReadTestCounters::new()) };
    static FAIL_NEXT_EXACT_LEGACY_CLEANUP: std::cell::Cell<bool> = const {
        std::cell::Cell::new(false)
    };
    static FAIL_NEXT_EXACT_LEGACY_TARGET_PUBLISH: std::cell::Cell<bool> = const {
        std::cell::Cell::new(false)
    };
    static FAIL_EXACT_LEGACY_TARGET_DIR_SYNCS: std::cell::Cell<usize> = const {
        std::cell::Cell::new(0)
    };
    static FAIL_NEXT_EXACT_LEGACY_JOURNAL_CLEANUP_DIR_SYNC: std::cell::Cell<bool> = const {
        std::cell::Cell::new(false)
    };
}

#[cfg(test)]
fn fail_next_event_manifest_write() {
    FAIL_NEXT_EVENT_MANIFEST_WRITE.with(|fail| fail.set(true));
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PromptBoardReadTestCounters {
    coordination_root_resolutions: usize,
    legacy_discovery_processes: usize,
    history_materializations: usize,
    event_decodes: usize,
}

#[cfg(test)]
impl PromptBoardReadTestCounters {
    const fn new() -> Self {
        Self {
            coordination_root_resolutions: 0,
            legacy_discovery_processes: 0,
            history_materializations: 0,
            event_decodes: 0,
        }
    }
}

#[cfg(test)]
fn reset_prompt_board_read_test_counters() {
    PROMPT_BOARD_READ_TEST_COUNTERS.with(|counters| {
        *counters.borrow_mut() = PromptBoardReadTestCounters::new();
    });
}

#[cfg(test)]
fn prompt_board_read_test_counters() -> PromptBoardReadTestCounters {
    PROMPT_BOARD_READ_TEST_COUNTERS.with(|counters| *counters.borrow())
}

#[cfg(test)]
thread_local! {
    static COORDINATION_GIT_SPAWNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Issue #4406: count the Git processes a Board read starts, so tests can pin
/// that a steady-state read starts none.
fn note_coordination_git_spawn() {
    #[cfg(test)]
    COORDINATION_GIT_SPAWNS.with(|count| count.set(count.get() + 1));
}

#[cfg(test)]
fn fail_next_exact_legacy_cleanup() {
    FAIL_NEXT_EXACT_LEGACY_CLEANUP.with(|fail| fail.set(true));
}

#[cfg(test)]
fn fail_next_exact_legacy_target_publish() {
    FAIL_NEXT_EXACT_LEGACY_TARGET_PUBLISH.with(|fail| fail.set(true));
}

#[cfg(test)]
fn fail_exact_legacy_target_dir_syncs(count: usize) {
    FAIL_EXACT_LEGACY_TARGET_DIR_SYNCS.with(|remaining| remaining.set(count));
}

#[cfg(test)]
fn fail_next_exact_legacy_journal_cleanup_dir_sync() {
    FAIL_NEXT_EXACT_LEGACY_JOURNAL_CLEANUP_DIR_SYNC.with(|fail| fail.set(true));
}

/// Who authored a Board entry: the human operator, an agent session, or
/// gwt itself (system notices).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuthorKind {
    User,
    Agent,
    System,
}

/// Semantic kind of a Board post (request / status / claim / ...). The kind
/// taxonomy is defined by the coordination guidance in
/// `crates/gwt-skills/src/coordination_guidance.rs`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BoardEntryKind {
    Request,
    Status,
    Next,
    Claim,
    Impact,
    Question,
    Blocked,
    Handoff,
    Decision,
}

/// Structural form of the worktree that originated a Board entry.
///
/// This is presentation and recovery provenance, not an Intake / Execution
/// behavioral lane (SPEC-1921 FR-196).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum BoardWorktreeForm {
    Ephemeral,
    BranchBacked,
    Unknown,
}

impl std::str::FromStr for BoardEntryKind {
    type Err = GwtError;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "request" => Ok(Self::Request),
            "status" => Ok(Self::Status),
            "next" => Ok(Self::Next),
            "claim" => Ok(Self::Claim),
            "impact" => Ok(Self::Impact),
            "question" => Ok(Self::Question),
            "blocked" => Ok(Self::Blocked),
            "handoff" => Ok(Self::Handoff),
            "decision" => Ok(Self::Decision),
            other => Err(GwtError::Other(format!(
                "unknown board entry kind: {other}"
            ))),
        }
    }
}

impl BoardEntryKind {
    /// SPEC-4833: the remote sharing boundary is fixed, never configurable.
    pub fn is_remote_shareable(&self) -> bool {
        matches!(self, Self::Decision | Self::Blocked | Self::Handoff)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Status => "status",
            Self::Next => "next",
            Self::Claim => "claim",
            Self::Impact => "impact",
            Self::Question => "question",
            Self::Blocked => "blocked",
            Self::Handoff => "handoff",
            Self::Decision => "decision",
        }
    }
}

/// What a [`BoardMention`] points at (user, agent, session, branch, or
/// workspace). Serialized into Board entries and used for mention matching.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BoardMentionTargetKind {
    User,
    Agent,
    Session,
    Branch,
    Workspace,
}

impl std::str::FromStr for BoardMentionTargetKind {
    type Err = GwtError;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "user" => Ok(Self::User),
            "agent" => Ok(Self::Agent),
            "session" => Ok(Self::Session),
            "branch" => Ok(Self::Branch),
            "workspace" => Ok(Self::Workspace),
            other => Err(GwtError::Other(format!(
                "unknown board mention target kind: {other}"
            ))),
        }
    }
}

impl BoardMentionTargetKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Agent => "agent",
            Self::Session => "session",
            Self::Branch => "branch",
            Self::Workspace => "workspace",
        }
    }
}

/// One `@mention` carried by a [`BoardEntry`]: a typed target plus an
/// optional display label. Written by the posting side (`board.post`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BoardMention {
    pub target_kind: BoardMentionTargetKind,
    pub target: String,
    #[serde(default)]
    pub label: Option<String>,
}

impl BoardMention {
    pub fn new(target_kind: BoardMentionTargetKind, target: impl Into<String>) -> Self {
        Self {
            target_kind,
            target: target.into(),
            label: None,
        }
    }

    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn typed_key(&self) -> String {
        format!("{}:{}", self.target_kind.as_str(), self.target)
    }
}

impl std::str::FromStr for BoardMention {
    type Err = GwtError;

    fn from_str(value: &str) -> Result<Self> {
        let trimmed = value.trim();
        let Some((kind, target)) = trimmed.split_once(':') else {
            return Err(GwtError::Other(format!(
                "board mention must use <kind>:<target>: {trimmed}"
            )));
        };
        let target = target.trim();
        if target.is_empty() {
            return Err(GwtError::Other(format!(
                "board mention target is empty: {trimmed}"
            )));
        }
        Ok(Self::new(kind.trim().parse()?, target))
    }
}

pub fn normalize_board_mentions(values: &[BoardMention]) -> Vec<BoardMention> {
    let mut normalized = Vec::new();
    for value in values {
        let target = value.target.trim();
        if target.is_empty() {
            continue;
        }
        let label = value
            .label
            .as_deref()
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .map(str::to_string);
        let mention = BoardMention {
            target_kind: value.target_kind.clone(),
            target: target.to_string(),
            label,
        };
        if normalized.iter().any(|item| item == &mention) {
            continue;
        }
        normalized.push(mention);
    }
    normalized
}

fn deserialize_board_audience<'de, D>(deserializer: D) -> std::result::Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Vec::<String>::deserialize(deserializer)?;
    Ok(normalize_board_audience(value))
}

fn deserialize_optional_trimmed_string<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(trimmed_or_none(Option::<String>::deserialize(
        deserializer,
    )?))
}

pub fn normalize_board_audience(values: Vec<String>) -> Vec<String> {
    normalize_audience(values)
}

/// Visibility filter used when reading the Board: everything, broadcast-only
/// entries (empty audience), or entries addressed to one workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardAudienceScope {
    All,
    Broadcast,
    Workspace(String),
}

pub fn board_entry_visible_for_scope(entry: &BoardEntry, scope: &BoardAudienceScope) -> bool {
    match scope {
        BoardAudienceScope::All => true,
        BoardAudienceScope::Broadcast => entry.audience.is_empty(),
        BoardAudienceScope::Workspace(workspace_id) => {
            entry_visible_for_workspace(entry, Some(workspace_id.as_str()))
        }
    }
}

pub fn filter_board_entries_for_scope(
    entries: Vec<BoardEntry>,
    scope: &BoardAudienceScope,
) -> Vec<BoardEntry> {
    entries
        .into_iter()
        .filter(|entry| board_entry_visible_for_scope(entry, scope))
        .collect()
}

/// SPEC-2359 FR-098/099/100: shared audience predicate for reminder
/// injection, workflow-policy duplicate-work coordination gate, CLI Board
/// view, and GUI Board pane. An entry is visible from Workspace `W` when
/// its `audience` is empty (broadcast) or contains `W`. An Unassigned
/// Agent (`current_workspace_id = None`) only sees broadcast entries.
pub fn entry_visible_for_workspace(entry: &BoardEntry, current_workspace_id: Option<&str>) -> bool {
    if entry.audience.is_empty() {
        return true;
    }
    let Some(id) = current_workspace_id
        .map(str::trim)
        .filter(|id| !id.is_empty())
    else {
        return false;
    };
    entry.audience.iter().any(|workspace| workspace == id)
}

pub fn board_entry_targets_self(entry: &BoardEntry, match_keys: &[String]) -> bool {
    entry
        .target_owners
        .iter()
        .any(|target| match_keys.iter().any(|key| key == target))
        || entry
            .mentions
            .iter()
            .any(|mention| match_keys.iter().any(|key| key == &mention.typed_key()))
}

/// The worktree form a Board post came from (SPEC-1974 FR-063).
///
/// This is *provenance*, not a behavioural lane: it records the shape of the
/// worktree the posting session was launched into, so a post made from a
/// branchless ephemeral worktree stays identifiable after that worktree is
/// gone. The vocabulary is Issue #3384's canonical worktree-form wording, and
/// the type is closed on purpose — the retired Intake / Execution action lanes
/// (SPEC #3245 Stage C) cannot be reintroduced through this field.
pub type BoardOriginWorktreeForm = BoardWorktreeForm;

/// One immutable post on the shared coordination Board. Appended by agents
/// and the user via `board.post`, persisted to the repo-local event log
/// (`.gwt/coordination/`), and projected into [`BoardProjection`] for the UI.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BoardEntry {
    pub id: String,
    pub author_kind: AuthorKind,
    pub author: String,
    pub kind: BoardEntryKind,
    pub body: String,
    /// Optional post title/subject (SPEC-2963). Distinct from `title_summary`
    /// (which tracks the agent window-title for drift detection). Rendered as
    /// the Teams `subject` / Slack header block / board card heading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_summary: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub parent_id: Option<String>,
    /// Board entry ids this post closes (Issue #3655). Only a `blocked` entry
    /// can be named here; anything else is ignored by the escalation fold.
    ///
    /// Deliberately separate from `parent_id`: threading says "this reply
    /// belongs under that post", which is true of any follow-up including the
    /// ones that report the block is still standing. Resolution is a much
    /// stronger claim and needs its own explicit word, or an agent chatting in
    /// a thread would silently retire the request it was discussing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolves_entry_ids: Vec<String>,
    pub created_at: UtcTimestamp,
    pub updated_at: UtcTimestamp,
    #[serde(default)]
    pub related_topics: Vec<String>,
    #[serde(default)]
    pub related_owners: Vec<String>,
    #[serde(default)]
    pub origin_branch: Option<String>,
    #[serde(default)]
    pub origin_session_id: Option<String>,
    #[serde(default)]
    pub origin_agent_id: Option<String>,
    /// Window-owned name captured when this immutable entry was authored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_agent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_worktree_form: Option<BoardWorktreeForm>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_trimmed_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub origin_recovery_id: Option<String>,
    #[serde(default)]
    pub target_owners: Vec<String>,
    #[serde(default)]
    pub mentions: Vec<BoardMention>,
    #[serde(
        default,
        deserialize_with = "deserialize_board_audience",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub audience: Vec<String>,
    /// What this post does to its Issue's open questions and disagreements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discussion: Option<BoardDiscussionAct>,
    /// What this post does to a conclusion of its Issue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<BoardConclusionAct>,
    /// The question to another person this post asks, answers or closes. Such
    /// posts travel to that person while the question is still open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person_question: Option<PersonQuestion>,
    /// Server-rendered, sanitized HTML of `body` (Markdown), populated only at
    /// the protocol-emit boundary for the web UI (SPEC-2963). Never persisted:
    /// `skip_deserializing` keeps it `None` on load and it is omitted when
    /// `None`, so it never enters the JSONL event log.
    #[serde(default, skip_serializing_if = "Option::is_none", skip_deserializing)]
    pub body_html: Option<String>,
}

impl BoardEntry {
    pub fn author_display_name(&self) -> String {
        let name = self
            .origin_agent_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty());
        match name {
            Some(name) if self.author_kind == AuthorKind::Agent => {
                format!("{name} ({})", self.author)
            }
            _ => self.author.clone(),
        }
    }

    pub fn with_origin_agent_name(mut self, value: impl Into<String>) -> Self {
        self.origin_agent_name = trimmed_or_none(Some(value.into()));
        self
    }

    pub fn with_origin_branch(mut self, value: impl Into<String>) -> Self {
        self.origin_branch = Some(value.into());
        self
    }

    pub fn with_origin_session_id(mut self, value: impl Into<String>) -> Self {
        self.origin_session_id = Some(value.into());
        self
    }

    pub fn with_origin_agent_id(mut self, value: impl Into<String>) -> Self {
        self.origin_agent_id = Some(value.into());
        self
    }

    pub fn with_origin_worktree_form(mut self, value: BoardWorktreeForm) -> Self {
        self.origin_worktree_form = Some(value);
        self
    }

    pub fn with_origin_recovery_id(mut self, value: impl Into<String>) -> Self {
        self.origin_recovery_id = trimmed_or_none(Some(value.into()));
        self
    }

    pub fn with_title_summary(mut self, value: impl Into<String>) -> Self {
        let value = value.into();
        self.title_summary = (!value.trim().is_empty()).then_some(value);
        self
    }

    /// Set the post title/subject (SPEC-2963). Trims and ignores empty.
    pub fn with_title(mut self, value: impl Into<String>) -> Self {
        let value = value.into();
        self.title = (!value.trim().is_empty()).then_some(value);
        self
    }

    pub fn with_target_owners(mut self, values: Vec<String>) -> Self {
        self.target_owners = values;
        self
    }

    pub fn with_target_owner(mut self, value: impl Into<String>) -> Self {
        self.target_owners.push(value.into());
        self
    }

    pub fn with_mentions(mut self, values: Vec<BoardMention>) -> Self {
        self.mentions = values;
        self
    }

    pub fn with_mention(mut self, value: BoardMention) -> Self {
        self.mentions.push(value);
        self
    }

    pub fn with_audience<S: Into<String>>(mut self, values: Vec<S>) -> Self {
        self.audience =
            normalize_board_audience(values.into_iter().map(Into::into).collect::<Vec<_>>());
        self
    }

    pub fn normalize_audience(&mut self) {
        self.audience = normalize_board_audience(std::mem::take(&mut self.audience));
    }

    fn normalize_recovery_origin(&mut self) {
        self.origin_recovery_id = trimmed_or_none(self.origin_recovery_id.take());
    }

    pub fn with_audience_workspace(mut self, value: impl Into<String>) -> Self {
        let trimmed = value.into().trim().to_string();
        if !trimmed.is_empty() && !self.audience.iter().any(|existing| existing == &trimmed) {
            self.audience.push(trimmed);
        }
        self
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        author_kind: AuthorKind,
        author: impl Into<String>,
        kind: BoardEntryKind,
        body: impl Into<String>,
        state: Option<String>,
        parent_id: Option<String>,
        related_topics: Vec<String>,
        related_owners: Vec<String>,
    ) -> Self {
        let now = UtcTimestamp::now();
        Self {
            id: Uuid::new_v4().to_string(),
            author_kind,
            author: author.into(),
            kind,
            body: body.into(),
            title: None,
            title_summary: None,
            state,
            parent_id,
            resolves_entry_ids: Vec::new(),
            created_at: now,
            updated_at: now,
            related_topics,
            related_owners,
            origin_branch: None,
            origin_session_id: None,
            origin_agent_id: None,
            origin_agent_name: None,
            origin_worktree_form: None,
            origin_recovery_id: None,
            target_owners: Vec::new(),
            mentions: Vec::new(),
            audience: Vec::new(),
            discussion: None,
            conclusion: None,
            person_question: None,
            body_html: None,
        }
    }
}

pub const BOARD_PAYLOAD_DIGEST_VERSION: u32 = 1;

/// Return the versioned digest of a Board entry's semantic payload.
///
/// The canonical payload includes display, routing, and origin semantics. It
/// deliberately excludes the caller-supplied entry identity, generated
/// timestamps, and derived HTML so a retry can reproduce the same logical
/// append without reproducing generated values (SPEC-1921 FR-196).
pub fn board_entry_payload_digest(entry: &BoardEntry) -> Result<String> {
    #[derive(Serialize)]
    struct CanonicalBoardPayloadV1<'a> {
        version: u32,
        author_kind: &'a AuthorKind,
        author: &'a str,
        kind: &'a BoardEntryKind,
        body: &'a str,
        title: &'a Option<String>,
        title_summary: &'a Option<String>,
        state: &'a Option<String>,
        parent_id: &'a Option<String>,
        // Preserve existing v1 digests when no resolution targets were supplied.
        #[serde(skip_serializing_if = "<[String]>::is_empty")]
        resolves_entry_ids: &'a [String],
        related_topics: &'a [String],
        related_owners: &'a [String],
        origin_branch: &'a Option<String>,
        origin_session_id: &'a Option<String>,
        origin_agent_id: &'a Option<String>,
        // Keep existing v1 digests unchanged for unnamed/legacy entries.
        #[serde(skip_serializing_if = "Option::is_none")]
        origin_agent_name: &'a Option<String>,
        origin_worktree_form: &'a Option<BoardWorktreeForm>,
        origin_recovery_id: Option<&'a str>,
        target_owners: &'a [String],
        mentions: &'a [BoardMention],
        audience: Vec<String>,
        // Keep existing v1 digests unchanged for posts without an act.
        #[serde(skip_serializing_if = "Option::is_none")]
        discussion: &'a Option<BoardDiscussionAct>,
        #[serde(skip_serializing_if = "Option::is_none")]
        conclusion: &'a Option<BoardConclusionAct>,
    }

    let origin_recovery_id = entry
        .origin_recovery_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let payload = CanonicalBoardPayloadV1 {
        version: BOARD_PAYLOAD_DIGEST_VERSION,
        author_kind: &entry.author_kind,
        author: &entry.author,
        kind: &entry.kind,
        body: &entry.body,
        title: &entry.title,
        title_summary: &entry.title_summary,
        state: &entry.state,
        parent_id: &entry.parent_id,
        resolves_entry_ids: &entry.resolves_entry_ids,
        related_topics: &entry.related_topics,
        related_owners: &entry.related_owners,
        origin_branch: &entry.origin_branch,
        origin_session_id: &entry.origin_session_id,
        origin_agent_id: &entry.origin_agent_id,
        origin_agent_name: &entry.origin_agent_name,
        origin_worktree_form: &entry.origin_worktree_form,
        origin_recovery_id,
        target_owners: &entry.target_owners,
        mentions: &entry.mentions,
        audience: normalize_board_audience(entry.audience.clone()),
        discussion: &entry.discussion,
        conclusion: &entry.conclusion,
    };
    let canonical_bytes = serde_json::to_vec(&payload).map_err(json_error)?;
    Ok(format!(
        "v{}:sha256:{}",
        BOARD_PAYLOAD_DIGEST_VERSION,
        hex::encode(Sha256::digest(canonical_bytes))
    ))
}

pub fn normalize_audience(values: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for value in values {
        let trimmed = value.trim().to_string();
        if trimmed.is_empty() {
            continue;
        }
        if out.iter().any(|existing| existing == &trimmed) {
            continue;
        }
        out.push(trimmed);
    }
    out
}

/// Raw origin (session provenance) inputs for a [`BoardEntryDraft`]. Blank
/// fields are dropped at [`BoardEntryDraft::finalize`] time, so callers can
/// pass session fields through without pre-checking each one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoardOrigin {
    pub branch: String,
    pub session_id: String,
    pub agent_id: String,
    pub agent_name: Option<String>,
    pub worktree_form: Option<BoardWorktreeForm>,
    pub recovery_id: String,
}

impl BoardOrigin {
    pub fn new(
        branch: impl Into<String>,
        session_id: impl Into<String>,
        agent_id: impl Into<String>,
    ) -> Self {
        Self {
            branch: branch.into(),
            session_id: session_id.into(),
            agent_id: agent_id.into(),
            agent_name: None,
            worktree_form: None,
            recovery_id: String::new(),
        }
    }

    pub fn with_agent_name(mut self, value: Option<String>) -> Self {
        self.agent_name = trimmed_or_none(value);
        self
    }

    pub fn with_worktree_form(mut self, value: BoardWorktreeForm) -> Self {
        self.worktree_form = Some(value);
        self
    }

    pub fn with_recovery_id(mut self, value: impl Into<String>) -> Self {
        self.recovery_id = value.into();
        self
    }
}

/// Validation failure raised by [`BoardEntryDraft::finalize`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BoardEntryDraftError {
    /// The post body is empty after trimming. The message is user-visible in
    /// both surfaces (GUI BoardError reply / CLI stderr), so it keeps the
    /// wording the GUI shipped before SPEC-3046.
    #[error("Board entry body is required")]
    EmptyBody,
    #[error("{0}")]
    InvalidDiscussion(String),
}

/// SPEC-3046: single domain-side constructor for Board posts. Both posting
/// surfaces (CLI `board.post` operation and the GUI Board window) assemble a
/// draft and call [`finalize`](Self::finalize), so the normalization and
/// validation rules that decide an entry's persisted shape live in exactly
/// one place. Surface-specific policy — author resolution (SPEC-1974),
/// audience resolution, parent existence checks — stays with the caller.
#[derive(Debug, Clone)]
pub struct BoardEntryDraft {
    pub author_kind: AuthorKind,
    pub author: String,
    pub kind: BoardEntryKind,
    pub body: String,
    pub title: Option<String>,
    pub title_summary: Option<String>,
    pub parent_id: Option<String>,
    /// Escalation ids this post closes (Issue #3655).
    pub resolves_entry_ids: Vec<String>,
    pub related_topics: Vec<String>,
    pub related_owners: Vec<String>,
    pub target_owners: Vec<String>,
    pub mentions: Vec<BoardMention>,
    pub audience: Vec<String>,
    /// Act on the Issue's discussion. A question opens one by itself.
    pub discussion: Option<BoardDiscussionAct>,
    /// Act on a conclusion of the Issue.
    pub conclusion: Option<BoardConclusionAct>,
    pub origin: BoardOrigin,
}

impl BoardEntryDraft {
    pub fn new(
        author_kind: AuthorKind,
        author: impl Into<String>,
        kind: BoardEntryKind,
        body: impl Into<String>,
    ) -> Self {
        Self {
            author_kind,
            author: author.into(),
            kind,
            body: body.into(),
            title: None,
            title_summary: None,
            parent_id: None,
            resolves_entry_ids: Vec::new(),
            related_topics: Vec::new(),
            related_owners: Vec::new(),
            target_owners: Vec::new(),
            mentions: Vec::new(),
            audience: Vec::new(),
            discussion: None,
            conclusion: None,
            origin: BoardOrigin::default(),
        }
    }

    /// Apply the shared normalization / validation rules and produce the
    /// persistable [`BoardEntry`] (SPEC-3046 FR-002 / FR-003): body is
    /// trimmed and must be non-empty; title / title_summary / parent_id are
    /// trimmed and dropped when blank; topics / owners / target_owners are
    /// sanitized via [`sanitize_board_terms`]; mentions and audience go
    /// through their existing normalizers; blank origin fields are dropped.
    pub fn finalize(self) -> std::result::Result<BoardEntry, BoardEntryDraftError> {
        let body = self.body.trim();
        if body.is_empty() {
            return Err(BoardEntryDraftError::EmptyBody);
        }
        let parent_id = self
            .parent_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let mut entry = BoardEntry::new(
            self.author_kind,
            self.author,
            self.kind,
            body,
            None,
            parent_id,
            sanitize_board_terms(&self.related_topics),
            sanitize_board_terms(&self.related_owners),
        );
        entry.title = trimmed_or_none(self.title);
        entry.title_summary = trimmed_or_none(self.title_summary);
        entry.resolves_entry_ids = sanitize_board_terms(&self.resolves_entry_ids);
        entry.target_owners = sanitize_board_terms(&self.target_owners);
        entry.mentions = normalize_board_mentions(&self.mentions);
        entry.audience = normalize_board_audience(self.audience);
        entry.discussion = match self.discussion {
            Some(act) => Some(
                act.normalized()
                    .map_err(BoardEntryDraftError::InvalidDiscussion)?,
            ),
            None if entry.kind == BoardEntryKind::Question => Some(BoardDiscussionAct::AskQuestion),
            None => None,
        };
        entry.conclusion = self
            .conclusion
            .map(BoardConclusionAct::normalized)
            .transpose()
            .map_err(BoardEntryDraftError::InvalidDiscussion)?;
        entry.origin_branch = blank_to_none(&self.origin.branch);
        entry.origin_session_id = blank_to_none(&self.origin.session_id);
        entry.origin_agent_id = blank_to_none(&self.origin.agent_id);
        entry.origin_agent_name = trimmed_or_none(self.origin.agent_name);
        entry.origin_worktree_form = self.origin.worktree_form;
        entry.origin_recovery_id = blank_to_none(&self.origin.recovery_id);
        Ok(entry)
    }
}

/// Trim each value, drop blanks, and dedupe first-wins while preserving
/// order — the shared shape rule for topics / owners / target_owners
/// (previously the GUI-local `sanitize_board_list`).
pub fn sanitize_board_terms(values: &[String]) -> Vec<String> {
    let mut sanitized = Vec::new();
    for value in values {
        let trimmed = value.trim();
        if trimmed.is_empty() || sanitized.iter().any(|item| item == trimmed) {
            continue;
        }
        sanitized.push(trimmed.to_string());
    }
    sanitized
}

fn trimmed_or_none(value: Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn blank_to_none(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

#[cfg(test)]
mod board_entry_draft_tests {
    use super::*;

    fn draft(body: &str) -> BoardEntryDraft {
        BoardEntryDraft::new(AuthorKind::Agent, "cli", BoardEntryKind::Status, body)
    }

    #[test]
    fn finalize_rejects_body_with_only_whitespace() {
        let result = draft("   \n\t").finalize();
        assert_eq!(result.unwrap_err(), BoardEntryDraftError::EmptyBody);
    }

    #[test]
    fn finalize_trims_body() {
        let entry = draft("  hello  ").finalize().expect("finalize");
        assert_eq!(entry.body, "hello");
    }

    #[test]
    fn finalize_passes_author_kind_author_and_kind_through() {
        let entry = BoardEntryDraft::new(AuthorKind::User, "You", BoardEntryKind::Question, "b")
            .finalize()
            .expect("finalize");
        assert_eq!(entry.author_kind, AuthorKind::User);
        assert_eq!(entry.author, "You");
        assert_eq!(entry.kind, BoardEntryKind::Question);
    }

    #[test]
    fn finalize_trims_title_and_drops_blank_title() {
        let mut d = draft("body");
        d.title = Some("  subject  ".to_string());
        d.title_summary = Some("   ".to_string());
        let entry = d.finalize().expect("finalize");
        assert_eq!(entry.title.as_deref(), Some("subject"));
        assert_eq!(entry.title_summary, None);
    }

    #[test]
    fn finalize_normalizes_parent_id_to_none_when_blank() {
        let mut d = draft("body");
        d.parent_id = Some("   ".to_string());
        let entry = d.finalize().expect("finalize");
        assert_eq!(entry.parent_id, None);

        let mut d = draft("body");
        d.parent_id = Some("  abc  ".to_string());
        let entry = d.finalize().expect("finalize");
        assert_eq!(entry.parent_id.as_deref(), Some("abc"));
    }

    #[test]
    fn finalize_sanitizes_related_lists_with_first_wins_dedupe() {
        let mut d = draft("body");
        d.related_topics = vec![
            " a ".to_string(),
            String::new(),
            "a".to_string(),
            "b".to_string(),
        ];
        d.related_owners = vec!["  ".to_string(), "o1".to_string(), " o1".to_string()];
        d.target_owners = vec!["t ".to_string(), "t".to_string()];
        let entry = d.finalize().expect("finalize");
        assert_eq!(entry.related_topics, vec!["a", "b"]);
        assert_eq!(entry.related_owners, vec!["o1"]);
        assert_eq!(entry.target_owners, vec!["t"]);
    }

    #[test]
    fn finalize_normalizes_mentions() {
        let mut d = draft("body");
        d.mentions = vec![
            BoardMention::new(BoardMentionTargetKind::Agent, "  alice  "),
            BoardMention::new(BoardMentionTargetKind::Agent, "alice"),
            BoardMention::new(BoardMentionTargetKind::Agent, "   "),
        ];
        let entry = d.finalize().expect("finalize");
        assert_eq!(entry.mentions.len(), 1);
        assert_eq!(entry.mentions[0].target, "alice");
    }

    #[test]
    fn finalize_normalizes_audience() {
        let mut d = draft("body");
        d.audience = vec![
            " ws-1 ".to_string(),
            "ws-1".to_string(),
            String::new(),
            "ws-2".to_string(),
        ];
        let entry = d.finalize().expect("finalize");
        assert_eq!(entry.audience, vec!["ws-1", "ws-2"]);
    }

    #[test]
    fn board_agent_name_snapshot_roundtrips_and_is_part_of_payload_identity() {
        let legacy = draft("body").finalize().unwrap();
        assert_eq!(
            board_entry_payload_digest(&legacy).unwrap(),
            "v1:sha256:f9e861f58e3dd36a96c05608e1aa697325c335f01c7ed0b56a30ff02984e5189"
        );
        let mut json = serde_json::to_value(&legacy).unwrap();
        json["origin_agent_name"] = serde_json::json!("ミオ");
        let named: BoardEntry = serde_json::from_value(json).unwrap();
        assert_eq!(
            serde_json::to_value(&named).unwrap()["origin_agent_name"],
            "ミオ"
        );
        assert_ne!(
            board_entry_payload_digest(&legacy).unwrap(),
            board_entry_payload_digest(&named).unwrap()
        );
        assert!(!same_board_payload(&legacy, &named));
        assert!(serde_json::to_value(&legacy)
            .unwrap()
            .get("origin_agent_name")
            .is_none());
    }

    #[test]
    fn finalize_drops_blank_origin_fields_and_keeps_nonblank() {
        let mut d = draft("body");
        d.origin =
            BoardOrigin::new("  ", "session-1", " agent-a ").with_agent_name(Some(" ミオ ".into()));
        let entry = d.finalize().expect("finalize");
        assert_eq!(entry.origin_branch, None);
        assert_eq!(entry.origin_session_id.as_deref(), Some("session-1"));
        assert_eq!(entry.origin_agent_id.as_deref(), Some("agent-a"));
        assert_eq!(entry.origin_agent_name.as_deref(), Some("ミオ"));
    }

    #[test]
    fn finalize_keeps_branchless_ephemeral_recovery_origin_and_drops_blank_recovery_id() {
        let mut d = draft("body");
        d.origin = BoardOrigin::new("  ", "session-1", "agent-a")
            .with_worktree_form(BoardWorktreeForm::Ephemeral)
            .with_recovery_id(" recovery-1 ");
        let entry = d.finalize().expect("finalize");
        assert_eq!(entry.origin_branch, None);
        assert_eq!(
            entry.origin_worktree_form,
            Some(BoardWorktreeForm::Ephemeral)
        );
        assert_eq!(entry.origin_recovery_id.as_deref(), Some("recovery-1"));

        let mut blank = draft("body");
        blank.origin =
            BoardOrigin::new("branch", "session-1", "agent-a").with_recovery_id(" \n\t ");
        let entry = blank.finalize().expect("finalize");
        assert_eq!(entry.origin_recovery_id, None);
    }

    #[test]
    fn finalize_defaults_leave_optional_fields_unset() {
        let entry = draft("body").finalize().expect("finalize");
        assert_eq!(entry.title, None);
        assert_eq!(entry.title_summary, None);
        assert_eq!(entry.parent_id, None);
        assert!(entry.related_topics.is_empty());
        assert!(entry.related_owners.is_empty());
        assert!(entry.target_owners.is_empty());
        assert!(entry.mentions.is_empty());
        assert!(entry.audience.is_empty());
        assert_eq!(entry.origin_branch, None);
        assert_eq!(entry.origin_session_id, None);
        assert_eq!(entry.origin_agent_id, None);
        assert_eq!(entry.origin_worktree_form, None);
        assert_eq!(entry.origin_recovery_id, None);
        assert_eq!(entry.state, None);
    }

    #[test]
    fn finalize_keeps_the_worktree_form_and_drops_a_blank_recovery_id() {
        // SPEC-1974 FR-063: the worktree form and the recovery identity travel
        // with the rest of the origin, and a blank recovery id is dropped the
        // same way a blank branch is.
        let mut d = draft("body");
        d.origin = BoardOrigin::new("  ", "session-1", "agent-a")
            .with_worktree_form(BoardOriginWorktreeForm::Ephemeral)
            .with_recovery_id("   ");
        let entry = d.finalize().expect("finalize");
        assert_eq!(
            entry.origin_worktree_form,
            Some(BoardOriginWorktreeForm::Ephemeral)
        );
        assert_eq!(entry.origin_recovery_id, None);

        let mut d = draft("body");
        d.origin = BoardOrigin::default().with_recovery_id("  recovery-7 ");
        let entry = d.finalize().expect("finalize");
        assert_eq!(entry.origin_recovery_id.as_deref(), Some("recovery-7"));
    }
}

/// One record in the append-only coordination event log. Currently only
/// Board posts; new variants extend the timeline without breaking readers.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CoordinationEvent {
    #[serde(alias = "board_post")]
    MessageAppended { entry: BoardEntry },
}

/// Materialized "hot" view of the newest Board entries
/// (`board.latest.json`). Rebuilt from the event log by gwt; older history is
/// loaded on demand as [`BoardHistoryPage`]s.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BoardProjection {
    #[serde(default)]
    pub entries: Vec<BoardEntry>,
    #[serde(default)]
    pub has_more_before: bool,
    #[serde(default)]
    pub oldest_entry_id: Option<String>,
    #[serde(default)]
    pub newest_entry_id: Option<String>,
    #[serde(default)]
    pub total_entries: usize,
    pub updated_at: UtcTimestamp,
}

impl Default for BoardProjection {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            has_more_before: false,
            oldest_entry_id: None,
            newest_entry_id: None,
            total_entries: 0,
            updated_at: UtcTimestamp::now(),
        }
    }
}

/// One backward pagination page of Board history read from the event log
/// segments.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct BoardHistoryPage {
    #[serde(default)]
    pub entries: Vec<BoardEntry>,
    #[serde(default)]
    pub has_more_before: bool,
}

/// One immutable Board materialization for the prompt reminder hot path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromptBoardRead {
    pub recent_entries: Vec<BoardEntry>,
    pub has_recent_own_status: bool,
    pub latest_own_status_at: Option<UtcTimestamp>,
    /// An append was still in flight. Keep both prompt cursors so its row is
    /// retried even when its timestamp predates this successful partial read.
    pub retry_from_previous_cursor: bool,
    /// Local append position; remote providers retain timestamp-based reads.
    pub next_cursor: Option<PromptBoardCursor>,
}

/// The end of a complete row in the append-only, fixed-width segment order.
/// An observed empty log has no segment, unlike an uninitialized sidecar cursor.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PromptBoardCursor {
    pub segment: Option<String>,
    pub offset: u64,
}

pub struct PromptBoardReadRequest<'a> {
    pub diff_since: UtcTimestamp,
    pub cursor: Option<&'a PromptBoardCursor>,
    pub scope: &'a BoardAudienceScope,
    pub status_author: &'a str,
    pub status_kind: &'a BoardEntryKind,
    pub status_since: UtcTimestamp,
}

impl PromptBoardRead {
    pub fn from_scoped_history(
        history: Vec<BoardEntry>,
        diff_since: UtcTimestamp,
        scope: &BoardAudienceScope,
        status_author: &str,
        status_kind: &BoardEntryKind,
        status_since: UtcTimestamp,
    ) -> Self {
        Self::from_history(
            history,
            diff_since,
            Some(scope),
            status_author,
            status_kind,
            status_since,
        )
    }

    pub fn from_channel_history(
        history: Vec<BoardEntry>,
        diff_since: UtcTimestamp,
        status_author: &str,
        status_kind: &BoardEntryKind,
        status_since: UtcTimestamp,
    ) -> Self {
        Self::from_history(
            history,
            diff_since,
            None,
            status_author,
            status_kind,
            status_since,
        )
    }

    fn from_history(
        history: Vec<BoardEntry>,
        diff_since: UtcTimestamp,
        scope: Option<&BoardAudienceScope>,
        status_author: &str,
        status_kind: &BoardEntryKind,
        status_since: UtcTimestamp,
    ) -> Self {
        let latest_own_status_at = history
            .iter()
            .filter(|entry| entry.author == status_author && entry.kind == *status_kind)
            .map(|entry| entry.updated_at)
            .max();
        Self {
            has_recent_own_status: latest_own_status_at
                .is_some_and(|updated_at| updated_at > status_since),
            recent_entries: history
                .into_iter()
                .filter(|entry| entry.updated_at > diff_since)
                .filter(|entry| {
                    scope.is_none_or(|scope| board_entry_visible_for_scope(entry, scope))
                })
                .collect(),
            latest_own_status_at,
            retry_from_previous_cursor: false,
            next_cursor: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct EventSegmentManifest {
    version: u32,
    active_segment: String,
    #[serde(default)]
    segments: Vec<EventSegmentMeta>,
    updated_at: UtcTimestamp,
}

struct PreparedCoordinationRoot {
    path: PathBuf,
    manifest: EventSegmentManifest,
}

impl EventSegmentManifest {
    fn total_entries(&self) -> usize {
        self.segments.iter().map(|segment| segment.entries).sum()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct EventSegmentMeta {
    file: String,
    #[serde(default)]
    entries: usize,
    #[serde(default)]
    bytes: u64,
    #[serde(default)]
    first_created_at: Option<UtcTimestamp>,
    #[serde(default)]
    last_created_at: Option<UtcTimestamp>,
    #[serde(default)]
    max_updated_at: Option<UtcTimestamp>,
    #[serde(default)]
    first_entry_id: Option<String>,
    #[serde(default)]
    last_entry_id: Option<String>,
}

enum EventAppendOutcome {
    ManifestUpdated(EventSegmentManifest),
    CommittedWithoutManifest { error: String },
}

/// Snapshot of the whole coordination state handed to consumers (currently
/// just the Board projection).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CoordinationSnapshot {
    pub board: BoardProjection,
}

/// Result of posting a Board entry when persistence and snapshot refresh have
/// distinct success boundaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardPostOutcome {
    /// The entry was committed and the refreshed snapshot is available.
    Refreshed(CoordinationSnapshot),
    /// The entry was committed, but the derived snapshot could not be loaded
    /// or updated. Callers must not retry the post solely because of this
    /// refresh failure.
    CommittedWithoutSnapshot {
        entry_id: String,
        refresh_error: String,
    },
}

impl BoardPostOutcome {
    /// Preserve the legacy `post_entry` contract for callers that require a
    /// refreshed snapshot and cannot consume the typed commit outcome.
    pub fn into_snapshot(self) -> Result<CoordinationSnapshot> {
        match self {
            Self::Refreshed(snapshot) => Ok(snapshot),
            Self::CommittedWithoutSnapshot {
                entry_id,
                refresh_error,
            } => Err(GwtError::Other(format!(
                "board entry {entry_id} was committed but snapshot refresh failed: {refresh_error}"
            ))),
        }
    }
}

/// Whether this exact append call materialized a new event or acknowledged an
/// already-materialized event with the same semantic payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardExactAppendDisposition {
    Appended,
    Replayed,
}

/// Durable acknowledgement returned by the exact recovery append path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardExactAppendReceipt {
    pub entry_id: String,
    pub payload_digest: String,
    pub disposition: BoardExactAppendDisposition,
    /// A derived manifest/projection refresh can fail after the event fsync.
    /// The receipt remains a successful committed acknowledgement and exposes
    /// the refresh error so callers do not retry as though the append failed.
    pub refresh_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardExactAppendConflictKind {
    PayloadMismatch,
    DuplicateIdentity,
}

/// Details of a deterministic Board identity conflict.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Board entry {entry_id} exact append conflict: {kind:?}")]
pub struct BoardExactAppendConflict {
    pub entry_id: String,
    pub kind: BoardExactAppendConflictKind,
    pub attempted_payload_digest: String,
    pub existing_payload_digests: Vec<String>,
}

/// Failure surface for the recovery-specific exact append API.
#[derive(Debug, thiserror::Error)]
pub enum BoardExactAppendError {
    #[error(transparent)]
    Conflict(#[from] BoardExactAppendConflict),
    #[error("exact Board recovery append is unsupported by this provider")]
    Unsupported,
    #[error(transparent)]
    Storage(#[from] GwtError),
}

pub type BoardExactAppendResult<T> = std::result::Result<T, BoardExactAppendError>;

enum BoardExactAppendDecision {
    Receipt(BoardExactAppendReceipt),
    Conflict(BoardExactAppendConflict),
}

pub fn coordination_dir(worktree_root: &Path) -> PathBuf {
    coordination_project_dir(worktree_root)
        .unwrap_or_else(|| legacy_coordination_dir(worktree_root))
}

pub fn coordination_events_path(worktree_root: &Path) -> PathBuf {
    coordination_dir(worktree_root).join(EVENTS_FILE_NAME)
}

pub fn coordination_events_segments_dir(worktree_root: &Path) -> PathBuf {
    coordination_dir(worktree_root).join(EVENTS_SEGMENTS_DIR_NAME)
}

pub fn coordination_events_manifest_path(worktree_root: &Path) -> PathBuf {
    coordination_dir(worktree_root).join(EVENTS_MANIFEST_FILE_NAME)
}

pub fn coordination_board_projection_path(worktree_root: &Path) -> PathBuf {
    coordination_dir(worktree_root).join(BOARD_PROJECTION_FILE_NAME)
}

pub fn coordination_discussion_index_path(worktree_root: &Path) -> PathBuf {
    coordination_dir(worktree_root).join(DISCUSSION_INDEX_FILE_NAME)
}

pub fn coordination_escalations_path(worktree_root: &Path) -> PathBuf {
    coordination_dir(worktree_root).join(ESCALATIONS_FILE_NAME)
}

fn coordination_lock_path(worktree_root: &Path) -> PathBuf {
    coordination_dir(worktree_root).join(".lock")
}

pub fn ensure_repo_local_files(worktree_root: &Path) -> Result<()> {
    if let Some(project_dir) = coordination_project_dir(worktree_root) {
        // Issue #4406: discovery runs `git worktree list`, which scales with
        // the worktree count; once migrated there is nothing left to find.
        if !coordination_migration_marker_path(&project_dir).exists() {
            let legacy_dirs = discover_legacy_coordination_dirs(worktree_root);
            migrate_legacy_coordination_dirs(&project_dir, &legacy_dirs)?;
        }
    }

    let dir = coordination_dir(worktree_root);
    std::fs::create_dir_all(&dir)?;
    ensure_segment_storage(&dir)?;
    if !coordination_board_projection_path(worktree_root).exists() {
        let snapshot = rebuild_snapshot_from_segments_root(&dir)?;
        write_atomic_json(
            &coordination_board_projection_path(worktree_root),
            &snapshot.board,
        )?;
    }

    Ok(())
}

fn ensure_repo_local_files_for_exact(worktree_root: &Path) -> Result<()> {
    if let Some(project_dir) = coordination_project_dir(worktree_root) {
        let legacy_dirs = discover_legacy_coordination_dirs(worktree_root);
        migrate_legacy_coordination_dirs(&project_dir, &legacy_dirs)?;
    }

    let dir = coordination_dir(worktree_root);
    std::fs::create_dir_all(&dir)?;
    ensure_segment_storage_without_legacy_import(&dir)
}

pub fn load_snapshot(worktree_root: &Path) -> Result<CoordinationSnapshot> {
    ensure_repo_local_files(worktree_root)?;
    let coordination_root = coordination_dir(worktree_root);
    let mut projection: BoardProjection =
        load_json_or_default(&coordination_board_projection_path(worktree_root))?;
    normalize_board_projection(&mut projection);
    let manifest = load_event_manifest_from_dir(&coordination_root)?;
    if legacy_event_log_needs_import(&coordination_root)?
        || projection_needs_rebuild(&projection, &manifest)
    {
        return with_coordination_lock(worktree_root, "board.snapshot.repair", || {
            repair_snapshot_locked(worktree_root)
        });
    }
    Ok(CoordinationSnapshot { board: projection })
}

/// Read the blocked-escalation index (Issue #3655).
///
/// The index is a derived file, so a missing or unreadable one is repaired by
/// replaying the event log rather than reported as an error: a reader asking
/// "who is blocked?" must never be told "the index is broken" when the answer
/// is recoverable from history that is already on disk.
pub fn load_escalation_store(worktree_root: &Path) -> Result<BoardEscalationStore> {
    ensure_repo_local_files(worktree_root)?;
    let path = coordination_escalations_path(worktree_root);
    if path.exists() {
        match load_json_or_default::<BoardEscalationStore>(&path) {
            Ok(store) if store.version == crate::board_escalation::ESCALATION_STORE_VERSION => {
                return Ok(store)
            }
            Ok(store) => {
                tracing::warn!(
                    version = store.version,
                    "board escalation index has an unknown version; rebuilding from the event log"
                );
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    "board escalation index is unreadable; rebuilding from the event log"
                );
            }
        }
    }
    with_coordination_lock(worktree_root, "board.escalations.repair", || {
        rebuild_escalation_store_locked(worktree_root)
    })
}

/// Every unblock request that is still standing, oldest first.
pub fn load_open_escalations(worktree_root: &Path) -> Result<Vec<BoardEscalation>> {
    Ok(load_escalation_store(worktree_root)?.open_escalations())
}

/// Open escalations concerning one owner (an Issue number as text).
pub fn load_open_escalations_for_owner(
    worktree_root: &Path,
    owner: &str,
) -> Result<Vec<BoardEscalation>> {
    Ok(load_escalation_store(worktree_root)?
        .open_for_owner(owner)
        .into_iter()
        .cloned()
        .collect())
}

/// How long a closed escalation stays in the index.
///
/// Long enough to explain a recently resolved blocker, short enough that a
/// years-old repository does not carry every unblock request it ever had. Open
/// escalations are never pruned at any age — an unanswered request is the most
/// important row in the file.
const RESOLVED_ESCALATION_RETENTION_DAYS: i64 = 30;

fn resolved_escalation_cutoff() -> UtcTimestamp {
    UtcTimestamp::now() - time::Duration::days(RESOLVED_ESCALATION_RETENTION_DAYS)
}

fn rebuild_escalation_store_in_memory(worktree_root: &Path) -> Result<BoardEscalationStore> {
    let coordination_root = coordination_dir(worktree_root);
    let mut entries = load_board_entries_from_segments_root(&coordination_root)?;
    entries.sort_by_key(|entry| entry.created_at);
    let mut store = BoardEscalationStore::from_entries(entries.iter());
    store.prune_resolved_before(resolved_escalation_cutoff());
    Ok(store)
}

fn rebuild_escalation_store_locked(worktree_root: &Path) -> Result<BoardEscalationStore> {
    let store = rebuild_escalation_store_in_memory(worktree_root)?;
    write_atomic_json(&coordination_escalations_path(worktree_root), &store)?;
    Ok(store)
}

fn load_escalation_store_for_update(worktree_root: &Path) -> Result<BoardEscalationStore> {
    let path = coordination_escalations_path(worktree_root);
    if !path.exists() {
        return rebuild_escalation_store_in_memory(worktree_root);
    }
    match load_json_or_default::<BoardEscalationStore>(&path) {
        Ok(store) if store.version == crate::board_escalation::ESCALATION_STORE_VERSION => {
            Ok(store)
        }
        Ok(store) => {
            tracing::warn!(
                version = store.version,
                "board escalation index has an unknown version; rebuilding from the event log"
            );
            rebuild_escalation_store_in_memory(worktree_root)
        }
        Err(error) => {
            tracing::warn!(
                %error,
                "board escalation index is unreadable; rebuilding from the event log"
            );
            rebuild_escalation_store_in_memory(worktree_root)
        }
    }
}

/// Re-insert blocked posts that `params.resolves` names but the on-disk index
/// no longer carries — typically because the index was rebuilt from the hot
/// Board window (Issue #3690).
fn restore_lost_resolve_targets(
    store: &mut BoardEscalationStore,
    worktree_root: &Path,
    target_ids: &[String],
) -> Result<bool> {
    let mut changed = false;
    let coordination_root = coordination_dir(worktree_root);
    for target_id in target_ids {
        let target_id = target_id.trim();
        if target_id.is_empty()
            || store
                .escalations
                .iter()
                .any(|escalation| escalation.entry_id == target_id)
        {
            continue;
        }
        let Some(historical) = find_board_entry_in_segments(&coordination_root, target_id)? else {
            continue;
        };
        if store.restore_lost_blocked(&historical) {
            changed = true;
        }
    }
    Ok(changed)
}

/// Fold one freshly appended entry into the index, already holding the
/// coordination lock.
///
/// A never-written or unreadable index is rebuilt from the whole log instead
/// of started from this single entry, so upgrading an existing repository does
/// not silently discard the escalations that were already open. The incoming
/// entry is always folded afterwards — a rebuild that dropped the resolve
/// would leave the PM unable to close overflowed blockers (Issue #3690).
fn update_escalation_store_locked(worktree_root: &Path, entry: &BoardEntry) -> Result<()> {
    let path = coordination_escalations_path(worktree_root);
    let mut store = load_escalation_store_for_update(worktree_root)?;
    let restored =
        restore_lost_resolve_targets(&mut store, worktree_root, &entry.resolves_entry_ids)?;
    let applied = store.apply_entry(entry);
    let pruned = store.prune_resolved_before(resolved_escalation_cutoff());
    if restored || applied || pruned || !path.exists() {
        write_atomic_json(&path, &store)?;
    }
    Ok(())
}

pub fn post_entry(worktree_root: &Path, entry: BoardEntry) -> Result<CoordinationSnapshot> {
    post_entry_outcome(worktree_root, entry)?.into_snapshot()
}

pub fn post_entry_outcome(worktree_root: &Path, entry: BoardEntry) -> Result<BoardPostOutcome> {
    let mut entry = entry;
    entry.normalize_audience();
    entry.normalize_recovery_origin();
    append_event_outcome(worktree_root, &CoordinationEvent::MessageAppended { entry })
}

/// Revalidate transient input after waiting for the Board lock. The predicate
/// must be non-blocking and must not acquire another lock.
pub fn post_entry_if_current(
    worktree_root: &Path,
    mut entry: BoardEntry,
    is_current: impl FnOnce() -> bool,
) -> Result<Option<BoardPostOutcome>> {
    entry.normalize_audience();
    entry.normalize_recovery_origin();
    with_append_lock(worktree_root, || {
        if !is_current() {
            return Ok(None);
        }
        append_event_locked_outcome(worktree_root, &CoordinationEvent::MessageAppended { entry })
            .map(Some)
    })
}

/// Append a caller-identified recovery entry exactly once.
///
/// Legacy import, segmented-history identity scan, duplicate arbitration, and
/// any new append all run while holding the same deadline-aware coordination
/// lock. Normal [`post_entry_outcome`] behavior remains unchanged.
pub fn post_entry_exact(
    worktree_root: &Path,
    mut entry: BoardEntry,
) -> BoardExactAppendResult<BoardExactAppendReceipt> {
    entry.normalize_audience();
    entry.normalize_recovery_origin();
    entry.body_html = None;
    let entry_id = entry.id.clone();
    let attempted_payload_digest = board_entry_payload_digest(&entry)?;

    let decision = with_coordination_lock(worktree_root, "board.append.exact", || {
        ensure_repo_local_files_for_exact(worktree_root)?;
        let coordination_root = coordination_dir(worktree_root);
        let imported_legacy = import_late_legacy_event_log_exact_locked(&coordination_root)?;
        let projection_refresh_error = refresh_exact_storage_locked(worktree_root, imported_legacy)
            .err()
            .map(|error| error.to_string());
        let matching_entries = load_board_entries_from_segments_root(&coordination_root)?
            .into_iter()
            .filter(|existing| existing.id == entry_id)
            .collect::<Vec<_>>();
        let existing_payload_digests = matching_entries
            .iter()
            .map(board_entry_payload_digest)
            .collect::<Result<Vec<_>>>()?;

        if matching_entries.len() > 1 {
            return Ok(BoardExactAppendDecision::Conflict(
                BoardExactAppendConflict {
                    entry_id,
                    kind: BoardExactAppendConflictKind::DuplicateIdentity,
                    attempted_payload_digest,
                    existing_payload_digests,
                },
            ));
        }

        if let Some(existing_payload_digest) = existing_payload_digests.first() {
            if existing_payload_digest != &attempted_payload_digest {
                return Ok(BoardExactAppendDecision::Conflict(
                    BoardExactAppendConflict {
                        entry_id,
                        kind: BoardExactAppendConflictKind::PayloadMismatch,
                        attempted_payload_digest,
                        existing_payload_digests,
                    },
                ));
            }

            return Ok(BoardExactAppendDecision::Receipt(BoardExactAppendReceipt {
                entry_id,
                payload_digest: attempted_payload_digest,
                disposition: BoardExactAppendDisposition::Replayed,
                refresh_error: projection_refresh_error,
            }));
        }

        let outcome = append_event_after_legacy_import_locked_outcome(
            worktree_root,
            &CoordinationEvent::MessageAppended { entry },
            imported_legacy && projection_refresh_error.is_some(),
        )?;
        let refresh_error = match outcome {
            BoardPostOutcome::Refreshed(_) => None,
            BoardPostOutcome::CommittedWithoutSnapshot { refresh_error, .. } => Some(refresh_error),
        };
        Ok(BoardExactAppendDecision::Receipt(BoardExactAppendReceipt {
            entry_id,
            payload_digest: attempted_payload_digest,
            disposition: BoardExactAppendDisposition::Appended,
            refresh_error,
        }))
    })
    .map_err(BoardExactAppendError::Storage)?;

    match decision {
        BoardExactAppendDecision::Receipt(receipt) => Ok(receipt),
        BoardExactAppendDecision::Conflict(conflict) => {
            Err(BoardExactAppendError::Conflict(conflict))
        }
    }
}

/// What a deterministic (caller-identified) Board append settled to
/// (SPEC-1974 FR-064).
///
/// All three are answers, not failures: they map onto the durable intent states
/// a recovery store tracks (FR-067). An `Err` from
/// [`post_entry_deterministic`] means the storage attempt itself failed and the
/// intent stays pending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardDeterministicOutcome {
    /// The identity was new; this call materialized it.
    Appended(BoardPostOutcome),
    /// The identity was already on the Board carrying this exact payload, so
    /// nothing was written. A retry after a lost response lands here.
    AlreadyMaterialized { entry_id: String },
    /// The identity is already on the Board carrying a *different* payload.
    /// Refused with zero mutation: reusing an identity for other content would
    /// make the id meaningless as a retry key.
    Conflicted { entry_id: String },
}

/// Append a Board post under a caller-supplied deterministic identity
/// (SPEC-1974 FR-064).
///
/// The identity, the existence check, and the append all happen under the same
/// exclusive coordination lock, so a post materializes exactly zero or one
/// times no matter how many times a crashed or disconnected caller replays it.
///
/// The lookup reads the segment log rather than the hot projection, so an
/// identity that has aged out of the projection is still recognized as
/// materialized.
pub fn post_entry_deterministic(
    worktree_root: &Path,
    entry: BoardEntry,
) -> Result<BoardDeterministicOutcome> {
    let mut entry = entry;
    entry.id = entry.id.trim().to_string();
    if entry.id.is_empty() {
        return Err(GwtError::Other(
            "a deterministic Board append requires a caller-supplied entry id".to_string(),
        ));
    }
    entry.normalize_audience();

    with_coordination_lock(worktree_root, "board.append.deterministic", || {
        ensure_repo_local_files(worktree_root)?;
        let coordination_root = coordination_dir(worktree_root);
        if let Some(existing) = find_board_entry_in_segments(&coordination_root, &entry.id)? {
            let entry_id = existing.id.clone();
            return Ok(if same_board_payload(&existing, &entry) {
                BoardDeterministicOutcome::AlreadyMaterialized { entry_id }
            } else {
                BoardDeterministicOutcome::Conflicted { entry_id }
            });
        }
        append_event_locked_outcome(worktree_root, &CoordinationEvent::MessageAppended { entry })
            .map(BoardDeterministicOutcome::Appended)
    })
}

/// Whether two posts sharing a deterministic id carry the same authored intent.
///
/// `created_at` / `updated_at` are excluded deliberately: a caller that crashed
/// before it learned the append's fate rebuilds the entry on restart and can
/// never reproduce the original clock reading, so comparing them would turn
/// every legitimate replay into a conflict. `body_html` is render-only and
/// never persisted. Everything the caller actually authored is compared.
fn same_board_payload(left: &BoardEntry, right: &BoardEntry) -> bool {
    // Destructured rather than field-by-field so that adding a field to
    // `BoardEntry` fails to compile here instead of silently dropping out of
    // the identity comparison.
    let BoardEntry {
        id: _,
        created_at: _,
        updated_at: _,
        body_html: _,
        author_kind,
        author,
        kind,
        body,
        title,
        title_summary,
        state,
        parent_id,
        resolves_entry_ids,
        related_topics,
        related_owners,
        origin_branch,
        origin_session_id,
        origin_agent_id,
        origin_agent_name,
        origin_worktree_form,
        origin_recovery_id,
        target_owners,
        mentions,
        audience,
        discussion,
        conclusion,
        person_question,
    } = left;

    author_kind == &right.author_kind
        && author == &right.author
        && kind == &right.kind
        && body == &right.body
        && title == &right.title
        && title_summary == &right.title_summary
        && state == &right.state
        && parent_id == &right.parent_id
        && resolves_entry_ids == &right.resolves_entry_ids
        && related_topics == &right.related_topics
        && related_owners == &right.related_owners
        && origin_branch == &right.origin_branch
        && origin_session_id == &right.origin_session_id
        && origin_agent_id == &right.origin_agent_id
        && origin_agent_name == &right.origin_agent_name
        && origin_worktree_form == &right.origin_worktree_form
        && origin_recovery_id == &right.origin_recovery_id
        && target_owners == &right.target_owners
        && mentions == &right.mentions
        && audience == &right.audience
        && discussion == &right.discussion
        && conclusion == &right.conclusion
        && person_question == &right.person_question
}

pub fn append_event(
    worktree_root: &Path,
    event: &CoordinationEvent,
) -> Result<CoordinationSnapshot> {
    append_event_outcome(worktree_root, event)?.into_snapshot()
}

fn append_event_outcome(
    worktree_root: &Path,
    event: &CoordinationEvent,
) -> Result<BoardPostOutcome> {
    with_append_lock(worktree_root, || {
        append_event_locked_outcome(worktree_root, event)
    })
}

fn with_append_lock<T>(worktree_root: &Path, append: impl FnOnce() -> Result<T>) -> Result<T> {
    with_coordination_lock(worktree_root, "board.append", || {
        if exact_legacy_import_transaction_pending(&coordination_dir(worktree_root))? {
            return Err(GwtError::Other(
                "exact Board legacy import recovery must complete before a normal append"
                    .to_string(),
            ));
        }
        ensure_repo_local_files(worktree_root)?;
        append()
    })
}

fn with_coordination_lock<T>(
    worktree_root: &Path,
    operation_name: &str,
    operation: impl FnOnce() -> Result<T>,
) -> Result<T> {
    std::fs::create_dir_all(coordination_dir(worktree_root))?;
    let lock = crate::operation_deadline::NamedFileLock::acquire(
        &coordination_lock_path(worktree_root),
        operation_name,
    )?;

    let result = operation();
    let unlock_result = lock.unlock();
    if let Err(error) = &unlock_result {
        tracing::warn!(
            path = %coordination_lock_path(worktree_root).display(),
            %error,
            "coordination operation completed but explicit unlock failed"
        );
    }
    arbitrate_coordination_lock_result(result, unlock_result)
}

fn arbitrate_coordination_lock_result<T>(
    operation_result: Result<T>,
    _unlock_result: std::io::Result<()>,
) -> Result<T> {
    operation_result
}

/// Fold a committed entry into the escalation index, best-effort.
///
/// The entry is already durable at this point, so an index failure must not
/// turn a successful post into an error the caller might retry — that would
/// duplicate the very unblock request the index exists to track. The index is
/// derived and self-heals on the next read.
fn update_escalation_store_after_commit(worktree_root: &Path, event: &CoordinationEvent) {
    let CoordinationEvent::MessageAppended { entry } = event;
    if let Err(error) = update_escalation_store_locked(worktree_root, entry) {
        tracing::warn!(
            entry_id = %entry.id,
            %error,
            "board entry committed but the escalation index could not be updated"
        );
    }
}

/// Same contract as [`update_escalation_store_after_commit`].
fn update_discussion_store_after_commit(worktree_root: &Path, event: &CoordinationEvent) {
    let CoordinationEvent::MessageAppended { entry } = event;
    if !BoardDiscussionStore::concerns(entry) {
        return;
    }
    let path = coordination_discussion_index_path(worktree_root);
    let update = || -> Result<()> {
        let mut store = match read_discussion_store(&path) {
            Some(store) => store,
            // Nothing took part yet: no act was ever posted here, so an
            // ordinary reply does not need the history folded.
            None if entry.discussion.is_none() && entry.conclusion.is_none() => return Ok(()),
            None => rebuild_discussion_store(worktree_root)?,
        };
        let applied = store.apply_entry(entry);
        let pruned = store.prune_closed_before(resolved_escalation_cutoff());
        if applied || pruned || !path.exists() {
            write_atomic_json(&path, &store)?;
        }
        Ok(())
    };
    if let Err(error) = update() {
        tracing::warn!(
            entry_id = %entry.id,
            %error,
            "board entry committed but the discussion index could not be updated"
        );
    }
}

fn read_discussion_store(path: &Path) -> Option<BoardDiscussionStore> {
    let raw = std::fs::read(path).ok()?;
    serde_json::from_slice::<BoardDiscussionStore>(&raw)
        .ok()
        .filter(|store| store.version == DISCUSSION_STORE_VERSION)
}

fn rebuild_discussion_store(worktree_root: &Path) -> Result<BoardDiscussionStore> {
    let mut entries = load_board_entries_from_segments_root(&coordination_dir(worktree_root))?;
    entries.sort_by_key(|entry| entry.created_at);
    let mut store = BoardDiscussionStore::from_entries(&entries);
    store.prune_closed_before(resolved_escalation_cutoff());
    Ok(store)
}

/// Open and recently closed questions and disagreements of this repository.
/// A lost or unknown index is rebuilt from the event log.
pub fn load_discussion_store(worktree_root: &Path) -> Result<BoardDiscussionStore> {
    let path = coordination_discussion_index_path(worktree_root);
    if let Some(store) = read_discussion_store(&path) {
        return Ok(store);
    }
    with_coordination_lock(worktree_root, "board.discussion.repair", || {
        ensure_repo_local_files_for_exact(worktree_root)?;
        let store = rebuild_discussion_store(worktree_root)?;
        write_atomic_json(&path, &store)?;
        Ok(store)
    })
}

/// Append posts that arrived from another machine, skipping identities this
/// Board already holds. The history is scanned once for the whole batch, so
/// callers pass only posts they have not recorded yet. Returns the appended ids.
///
/// Unlike [`post_entry_exact`] a known identity is never compared: the shared
/// copy of a local post carries privacy masks and is expected to differ.
pub fn import_remote_entries(
    worktree_root: &Path,
    entries: Vec<BoardEntry>,
) -> Result<Vec<String>> {
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    with_coordination_lock(worktree_root, "board.append.remote", || {
        ensure_repo_local_files(worktree_root)?;
        let mut known: HashSet<String> =
            load_board_entries_from_segments_root(&coordination_dir(worktree_root))?
                .into_iter()
                .map(|entry| entry.id)
                .collect();
        let mut appended = Vec::new();
        for mut entry in entries {
            if !known.insert(entry.id.clone()) {
                continue;
            }
            entry.normalize_audience();
            entry.normalize_recovery_origin();
            entry.body_html = None;
            let id = entry.id.clone();
            append_event_locked_outcome(
                worktree_root,
                &CoordinationEvent::MessageAppended { entry },
            )?;
            appended.push(id);
        }
        Ok(appended)
    })
}

fn append_event_locked_outcome(
    worktree_root: &Path,
    event: &CoordinationEvent,
) -> Result<BoardPostOutcome> {
    let coordination_root = coordination_dir(worktree_root);
    let imported_legacy = import_late_legacy_event_log_locked(&coordination_root)?;
    append_event_after_legacy_import_locked_outcome(worktree_root, event, imported_legacy)
}

fn append_event_after_legacy_import_locked_outcome(
    worktree_root: &Path,
    event: &CoordinationEvent,
    imported_legacy: bool,
) -> Result<BoardPostOutcome> {
    let coordination_root = coordination_dir(worktree_root);
    let entry_id = match event {
        CoordinationEvent::MessageAppended { entry } => entry.id.clone(),
    };
    let manifest = match append_event_to_segments_root_outcome(
        &coordination_root,
        event,
        EVENT_SEGMENT_MAX_BYTES,
    )? {
        EventAppendOutcome::ManifestUpdated(manifest) => manifest,
        EventAppendOutcome::CommittedWithoutManifest { error } => {
            update_escalation_store_after_commit(worktree_root, event);
            update_discussion_store_after_commit(worktree_root, event);
            return Ok(BoardPostOutcome::CommittedWithoutSnapshot {
                entry_id,
                refresh_error: error,
            });
        }
    };
    update_escalation_store_after_commit(worktree_root, event);
    update_discussion_store_after_commit(worktree_root, event);

    let refresh_result = (|| -> Result<CoordinationSnapshot> {
        let mut projection: BoardProjection =
            load_json_or_default(&coordination_board_projection_path(worktree_root))?;
        match event {
            CoordinationEvent::MessageAppended { entry } => {
                projection.entries.push(entry.clone());
                projection.entries.sort_by_key(|entry| entry.created_at);
                if projection.entries.len() > HOT_PROJECTION_ENTRY_LIMIT {
                    let start = projection.entries.len() - HOT_PROJECTION_ENTRY_LIMIT;
                    projection.entries = projection.entries.split_off(start);
                }
                projection.total_entries = manifest.total_entries();
                projection.has_more_before = projection.total_entries > projection.entries.len();
                projection.oldest_entry_id =
                    projection.entries.first().map(|entry| entry.id.clone());
                projection.newest_entry_id =
                    projection.entries.last().map(|entry| entry.id.clone());
                projection.updated_at = UtcTimestamp::now();
            }
        }
        let snapshot = if imported_legacy || projection_needs_rebuild(&projection, &manifest) {
            rebuild_snapshot_from_segments_root(&coordination_root)?
        } else {
            CoordinationSnapshot { board: projection }
        };
        write_atomic_json(
            &coordination_board_projection_path(worktree_root),
            &snapshot.board,
        )?;
        Ok(snapshot)
    })();

    Ok(match refresh_result {
        Ok(snapshot) => BoardPostOutcome::Refreshed(snapshot),
        Err(error) => BoardPostOutcome::CommittedWithoutSnapshot {
            entry_id,
            refresh_error: error.to_string(),
        },
    })
}

fn repair_snapshot_locked(worktree_root: &Path) -> Result<CoordinationSnapshot> {
    let coordination_root = coordination_dir(worktree_root);
    import_late_legacy_event_log_locked(&coordination_root)?;
    let snapshot = rebuild_snapshot_from_segments_root(&coordination_root)?;
    write_atomic_json(
        &coordination_board_projection_path(worktree_root),
        &snapshot.board,
    )?;
    Ok(snapshot)
}

fn refresh_exact_storage_locked(worktree_root: &Path, force_rebuild: bool) -> Result<()> {
    let coordination_root = coordination_dir(worktree_root);
    let manifest = load_and_repair_event_manifest_locked(&coordination_root)?;
    let projection_path = coordination_board_projection_path(worktree_root);
    let projection: BoardProjection = match load_json_or_default(&projection_path) {
        Ok(projection) => projection,
        Err(_) => {
            repair_snapshot_locked(worktree_root)?;
            return Ok(());
        }
    };
    if force_rebuild || projection_needs_rebuild(&projection, &manifest) {
        repair_snapshot_locked(worktree_root)?;
    }
    Ok(())
}

pub fn rebuild_snapshot_from_events(event_path: &Path) -> Result<CoordinationSnapshot> {
    if !event_path.exists() {
        File::create(event_path)?;
    }
    let mut board_entries = load_legacy_board_events_from_path(event_path)?
        .into_iter()
        .map(|event| {
            let CoordinationEvent::MessageAppended { entry } = event;
            entry
        })
        .collect::<Vec<_>>();

    board_entries.sort_by_key(|entry| entry.created_at);

    let now = UtcTimestamp::now();

    Ok(CoordinationSnapshot {
        board: build_hot_projection(board_entries, now),
    })
}

pub fn rebuild_snapshot_from_segments(worktree_root: &Path) -> Result<CoordinationSnapshot> {
    ensure_repo_local_files(worktree_root)?;
    rebuild_snapshot_from_segments_root(&coordination_dir(worktree_root))
}

fn rebuild_snapshot_from_segments_root(coordination_root: &Path) -> Result<CoordinationSnapshot> {
    let entries = load_board_entries_from_segments_root(coordination_root)?;
    Ok(CoordinationSnapshot {
        board: build_hot_projection(entries, UtcTimestamp::now()),
    })
}

fn build_hot_projection(mut entries: Vec<BoardEntry>, updated_at: UtcTimestamp) -> BoardProjection {
    for entry in &mut entries {
        entry.normalize_audience();
        entry.normalize_recovery_origin();
    }
    entries.sort_by_key(|entry| entry.created_at);
    let total_entries = entries.len();
    let has_more_before = total_entries > HOT_PROJECTION_ENTRY_LIMIT;
    if has_more_before {
        let start = total_entries - HOT_PROJECTION_ENTRY_LIMIT;
        entries = entries.split_off(start);
    }
    let oldest_entry_id = entries.first().map(|entry| entry.id.clone());
    let newest_entry_id = entries.last().map(|entry| entry.id.clone());
    BoardProjection {
        entries,
        has_more_before,
        oldest_entry_id,
        newest_entry_id,
        total_entries,
        updated_at,
    }
}

fn normalize_board_projection(projection: &mut BoardProjection) {
    for entry in &mut projection.entries {
        entry.normalize_audience();
        entry.normalize_recovery_origin();
    }
}

pub fn load_snapshot_for_scope(
    worktree_root: &Path,
    scope: &BoardAudienceScope,
) -> Result<CoordinationSnapshot> {
    if *scope == BoardAudienceScope::All {
        return load_snapshot(worktree_root);
    }
    ensure_repo_local_files(worktree_root)?;
    let entries = load_board_entries_from_segments_root(&coordination_dir(worktree_root))?;
    Ok(CoordinationSnapshot {
        board: build_hot_projection(
            filter_board_entries_for_scope(entries, scope),
            UtcTimestamp::now(),
        ),
    })
}

/// Issue #4406: a Board view filtered to one audience scope, together with the
/// hot-projection position it was derived from, so the next refresh can apply
/// only what was posted since.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedBoardView {
    pub scope: BoardAudienceScope,
    pub board: BoardProjection,
    source_total_entries: usize,
    source_newest_entry_id: Option<String>,
}

/// How [`refresh_scoped_board_view`] produced its view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopedBoardRefresh {
    /// Nothing was posted since the previous view.
    Unchanged,
    /// Only the posts since the previous view were applied.
    Appended,
    /// The view was rebuilt from the full history.
    Rebuilt,
}

impl ScopedBoardView {
    fn derived_from(
        scope: &BoardAudienceScope,
        board: BoardProjection,
        hot: &BoardProjection,
    ) -> Self {
        Self {
            scope: scope.clone(),
            board,
            source_total_entries: hot.total_entries,
            source_newest_entry_id: hot.newest_entry_id.clone(),
        }
    }
}

/// Refresh a scoped Board view (Issue #4406).
///
/// A scoped view is the newest [`HOT_PROJECTION_ENTRY_LIMIT`] entries visible
/// to the scope, which can reach past the hot projection, so building one
/// reads the whole history. Posts only append, though: when the hot projection
/// holds exactly the entries posted since `previous`, those are applied to it
/// and the history is not read again. Anything else — a first load, another
/// scope, a backdated entry, more posts than the hot projection keeps — is
/// rebuilt from the history.
pub fn refresh_scoped_board_view(
    worktree_root: &Path,
    scope: &BoardAudienceScope,
    previous: Option<ScopedBoardView>,
) -> Result<(ScopedBoardView, ScopedBoardRefresh)> {
    let hot = load_snapshot(worktree_root)?.board;
    if let Some(previous) = previous.filter(|previous| previous.scope == *scope) {
        if let Some(appended) = entries_posted_since(
            &hot,
            previous.source_total_entries,
            previous.source_newest_entry_id.as_deref(),
        ) {
            if appended.is_empty() {
                return Ok((previous, ScopedBoardRefresh::Unchanged));
            }
            let mut board = previous.board;
            // A rebuild reads the history after the hot projection, so it can
            // already hold a post that the hot projection now reports as new.
            let visible = appended
                .iter()
                .filter(|entry| board_entry_visible_for_scope(entry, scope))
                .filter(|entry| !board.entries.iter().any(|known| known.id == entry.id))
                .cloned()
                .collect::<Vec<_>>();
            board.total_entries += visible.len();
            board.entries.extend(visible);
            let excess = board
                .entries
                .len()
                .saturating_sub(HOT_PROJECTION_ENTRY_LIMIT);
            board.entries.drain(..excess);
            board.has_more_before = board.total_entries > board.entries.len();
            board.oldest_entry_id = board.entries.first().map(|entry| entry.id.clone());
            board.newest_entry_id = board.entries.last().map(|entry| entry.id.clone());
            board.updated_at = hot.updated_at;
            let view = ScopedBoardView::derived_from(scope, board, &hot);
            return Ok((view, ScopedBoardRefresh::Appended));
        }
    }
    let board = if *scope == BoardAudienceScope::All {
        hot.clone()
    } else {
        load_snapshot_for_scope(worktree_root, scope)?.board
    };
    let view = ScopedBoardView::derived_from(scope, board, &hot);
    Ok((view, ScopedBoardRefresh::Rebuilt))
}

/// The hot-projection entries posted after the entry `previous_newest`, or
/// `None` when they are not exactly the `hot.total_entries - previous_total`
/// posts made since (a backdated entry, or more posts than the hot projection
/// keeps).
fn entries_posted_since<'a>(
    hot: &'a BoardProjection,
    previous_total: usize,
    previous_newest: Option<&str>,
) -> Option<&'a [BoardEntry]> {
    let posted = hot.total_entries.checked_sub(previous_total)?;
    let start = match previous_newest {
        Some(id) => hot.entries.iter().position(|entry| entry.id == id)? + 1,
        None => 0,
    };
    let since = &hot.entries[start..];
    (since.len() == posted).then_some(since)
}

fn load_json_or_default<T>(path: &Path) -> Result<T>
where
    T: serde::de::DeserializeOwned + Default,
{
    if !path.exists() {
        return Ok(T::default());
    }
    let raw = std::fs::read_to_string(path)?;
    if raw.trim().is_empty() {
        return Ok(T::default());
    }
    serde_json::from_str(&raw).map_err(json_error)
}

fn legacy_coordination_dir(worktree_root: &Path) -> PathBuf {
    worktree_root.join(COORDINATION_RELATIVE_DIR)
}

fn coordination_project_dir(worktree_root: &Path) -> Option<PathBuf> {
    let repo_root = coordination_repo_root(worktree_root)?;
    Some(gwt_project_dir_for_repo_path(&repo_root).join("coordination"))
}

/// Issue #4406: every coordination path helper resolves the repository root,
/// and each resolution used to start `git rev-parse`. Cache successful roots
/// for the process, validating their current Git layout without subprocesses
/// (Issue #5397). Do not cache failures: a directory may become a repository.
fn coordination_repo_root(worktree_root: &Path) -> Option<PathBuf> {
    // Issue #3777 AC-1: counted per call, not per cache miss — the property
    // under test is that the prompt hot path asks for the root once.
    #[cfg(test)]
    PROMPT_BOARD_READ_TEST_COUNTERS.with(|counters| {
        counters.borrow_mut().coordination_root_resolutions += 1;
    });

    static RESOLVED: std::sync::OnceLock<std::sync::Mutex<HashMap<PathBuf, PathBuf>>> =
        std::sync::OnceLock::new();
    let cache = RESOLVED.get_or_init(Default::default);
    let mut resolved = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(repo_root) = resolved.get(worktree_root) {
        if coordination_repo_root_from_files(worktree_root).as_ref() == Some(repo_root) {
            return Some(repo_root.clone());
        }
        resolved.remove(worktree_root);
    }
    drop(resolved);
    let repo_root = resolve_coordination_repo_root(worktree_root)?;
    cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(worktree_root.to_path_buf(), repo_root.clone());
    Some(repo_root)
}

fn coordination_repo_root_from_files(worktree_root: &Path) -> Option<PathBuf> {
    // Canonicalize before walking ancestors so nested relative paths and
    // symlinks discover the same repository as Git. Missing paths invalidate.
    let worktree_root = dunce::canonicalize(worktree_root).ok()?;
    if !worktree_root.is_dir() {
        return None;
    }
    if let Some(repository_path) = worktree_root
        .ancestors()
        .find(|path| path.join(".git").exists() || is_bare_git_dir(path))
    {
        let common_dir = crate::repo_hash::repository_common_dir(repository_path)?;
        let common_dir = dunce::canonicalize(common_dir)
            .ok()
            .filter(|path| is_bare_git_dir(path))?;
        return if common_dir.file_name() == Some(std::ffi::OsStr::new(".git")) {
            common_dir.parent().map(Path::to_path_buf)
        } else {
            Some(common_dir)
        };
    }
    // Preserve configured bare-repository preference and legacy selection.
    coordination_child_bare_repo(&worktree_root)
}

fn resolve_coordination_repo_root(worktree_root: &Path) -> Option<PathBuf> {
    if let Some(common) = crate::repo_hash::repository_common_dir(worktree_root).filter(|dir| {
        dir.join("HEAD").is_file() && dir.join("objects").is_dir() && dir.join("refs").is_dir()
    }) {
        let root = if common.file_name().is_some_and(|name| name == ".git") {
            common.parent()?
        } else {
            &common
        };
        return Some(dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()));
    }
    // Issue #3629 AC-1/AC-2: a workspace-home layout root cannot resolve
    // through git — skip the guaranteed exit-128 spawn and use the child
    // bare repository directly.
    if !crate::paths::git_repository_discovery_possible(worktree_root) {
        return coordination_child_bare_repo(worktree_root);
    }
    note_coordination_git_spawn();
    let output = crate::process::run_git_logged_scrubbed(
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        Some(worktree_root),
    )
    .ok();
    if let Some(output) = output.filter(|output| output.status.success()) {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let common_dir = stdout
            .lines()
            .next()
            .map(str::trim)
            .filter(|value| !value.is_empty())?;
        let common_dir = PathBuf::from(common_dir);
        let repo_root = if common_dir.file_name().and_then(|name| name.to_str()) == Some(".git") {
            common_dir.parent()?.to_path_buf()
        } else {
            common_dir
        };
        return Some(dunce::canonicalize(&repo_root).unwrap_or(repo_root));
    }
    coordination_child_bare_repo(worktree_root)
}

fn coordination_child_bare_repo(worktree_root: &Path) -> Option<PathBuf> {
    if let Ok(Some(config)) = BareProjectConfig::load(worktree_root) {
        let candidate = worktree_root.join(config.bare_repo_name);
        if is_bare_git_dir(&candidate) {
            return Some(dunce::canonicalize(&candidate).unwrap_or(candidate));
        }
    }

    let entries = std::fs::read_dir(worktree_root).ok()?;
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| is_bare_git_dir(path))
        .min()
        .map(|path| dunce::canonicalize(&path).unwrap_or(path))
}

fn is_bare_git_dir(path: &Path) -> bool {
    path.join("HEAD").exists() && path.join("objects").exists() && path.join("refs").exists()
}

fn coordination_migration_marker_path(project_dir: &Path) -> PathBuf {
    project_dir.join(MIGRATION_MARKER_FILE_NAME)
}

fn coordination_events_segments_dir_from_root(coordination_root: &Path) -> PathBuf {
    coordination_root.join(EVENTS_SEGMENTS_DIR_NAME)
}

fn coordination_events_manifest_path_from_root(coordination_root: &Path) -> PathBuf {
    coordination_root.join(EVENTS_MANIFEST_FILE_NAME)
}

fn coordination_legacy_events_path_from_root(coordination_root: &Path) -> PathBuf {
    coordination_root.join(EVENTS_FILE_NAME)
}

fn initial_segment_file_name() -> String {
    segment_file_name(1)
}

fn segment_file_name(index: usize) -> String {
    format!("{index:016}.jsonl")
}

fn initial_event_manifest() -> EventSegmentManifest {
    let active_segment = initial_segment_file_name();
    EventSegmentManifest {
        version: EVENT_MANIFEST_VERSION,
        active_segment: active_segment.clone(),
        segments: vec![EventSegmentMeta {
            file: active_segment,
            entries: 0,
            bytes: 0,
            first_created_at: None,
            last_created_at: None,
            max_updated_at: None,
            first_entry_id: None,
            last_entry_id: None,
        }],
        updated_at: UtcTimestamp::now(),
    }
}

fn ensure_segment_storage(coordination_root: &Path) -> Result<()> {
    ensure_segment_storage_with_legacy_import(coordination_root, true)
}

fn ensure_segment_storage_without_legacy_import(coordination_root: &Path) -> Result<()> {
    ensure_segment_storage_with_legacy_import(coordination_root, false)
}

fn ensure_segment_storage_with_legacy_import(
    coordination_root: &Path,
    import_legacy: bool,
) -> Result<()> {
    std::fs::create_dir_all(coordination_root)?;
    let manifest_path = coordination_events_manifest_path_from_root(coordination_root);
    let segments_dir = coordination_events_segments_dir_from_root(coordination_root);
    let legacy_events_path = coordination_legacy_events_path_from_root(coordination_root);

    if manifest_path.exists() {
        let manifest = load_event_manifest_from_dir(coordination_root)?;
        std::fs::create_dir_all(&segments_dir)?;
        let active_path = segments_dir.join(&manifest.active_segment);
        if !active_path.exists() {
            File::create(active_path)?;
        }
        return Ok(());
    }

    if import_legacy && legacy_events_path.exists() {
        migrate_legacy_event_log_to_segments(coordination_root)?;
        return Ok(());
    }

    if segments_dir.exists() {
        let manifest = rebuild_event_manifest_from_segments(coordination_root)?;
        write_event_manifest(coordination_root, &manifest)?;
        return Ok(());
    }

    std::fs::create_dir_all(&segments_dir)?;
    let manifest = initial_event_manifest();
    File::create(segments_dir.join(&manifest.active_segment))?;
    write_event_manifest(coordination_root, &manifest)
}

fn rebuild_event_manifest_from_segments(coordination_root: &Path) -> Result<EventSegmentManifest> {
    let segments_dir = coordination_events_segments_dir_from_root(coordination_root);
    std::fs::create_dir_all(&segments_dir)?;
    let mut segment_files = std::fs::read_dir(&segments_dir)?
        .filter_map(std::result::Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("jsonl") {
                return None;
            }
            let file_name = path.file_name()?.to_str()?.to_string();
            Some(file_name)
        })
        .collect::<Vec<_>>();
    segment_files.sort();

    if segment_files.is_empty() {
        let manifest = initial_event_manifest();
        File::create(segments_dir.join(&manifest.active_segment))?;
        return Ok(manifest);
    }

    let mut segments = Vec::with_capacity(segment_files.len());
    for file in segment_files {
        let path = segments_dir.join(&file);
        let events = load_events_from_path(&path)?;
        let mut meta = EventSegmentMeta {
            file,
            entries: 0,
            bytes: path.metadata().map(|metadata| metadata.len()).unwrap_or(0),
            first_created_at: None,
            last_created_at: None,
            max_updated_at: None,
            first_entry_id: None,
            last_entry_id: None,
        };
        for event in events {
            let CoordinationEvent::MessageAppended { entry } = event;
            meta.entries += 1;
            if meta.first_created_at.is_none() {
                meta.first_created_at = Some(entry.created_at);
                meta.first_entry_id = Some(entry.id.clone());
            }
            meta.last_created_at = Some(entry.created_at);
            meta.max_updated_at = Some(
                meta.max_updated_at
                    .map_or(entry.updated_at, |current| current.max(entry.updated_at)),
            );
            meta.last_entry_id = Some(entry.id);
        }
        segments.push(meta);
    }

    let active_segment = segments
        .last()
        .map(|segment| segment.file.clone())
        .unwrap_or_else(initial_segment_file_name);
    Ok(EventSegmentManifest {
        version: EVENT_MANIFEST_VERSION,
        active_segment,
        segments,
        updated_at: UtcTimestamp::now(),
    })
}

fn coordination_git_command() -> std::process::Command {
    let mut command = crate::process::hidden_command("git");
    crate::process::scrub_git_env(&mut command);

    // A test's thread-local HOME is not inherited by the Git child.
    #[cfg(test)]
    if let Some(home) = crate::test_support::gwt_home_override() {
        command.env("HOME", &home).env("USERPROFILE", &home);
    }

    command
}

fn discover_legacy_coordination_dirs(worktree_root: &Path) -> Vec<PathBuf> {
    let repo_root = coordination_repo_root(worktree_root);
    discover_legacy_coordination_dirs_with_repo_root(worktree_root, repo_root.as_deref())
}

fn discover_legacy_coordination_dirs_with_repo_root(
    worktree_root: &Path,
    repo_root: Option<&Path>,
) -> Vec<PathBuf> {
    #[cfg(test)]
    PROMPT_BOARD_READ_TEST_COUNTERS.with(|counters| {
        counters.borrow_mut().legacy_discovery_processes += 1;
    });

    let list_root = repo_root.unwrap_or(worktree_root);
    note_coordination_git_spawn();
    let mut cmd = coordination_git_command();
    cmd.args(["worktree", "list", "--porcelain"])
        .current_dir(list_root);
    let output = cmd.output();
    let mut dirs = match output {
        Ok(output) if output.status.success() => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            stdout
                .lines()
                .filter_map(|line| line.strip_prefix("worktree "))
                .map(PathBuf::from)
                .map(|path| legacy_coordination_dir(&path))
                .collect::<Vec<_>>()
        }
        _ => vec![legacy_coordination_dir(worktree_root)],
    };
    dirs.push(legacy_coordination_dir(worktree_root));
    if let Some(repo_root) = repo_root
        .filter(|root| is_bare_git_dir(root))
        .and_then(Path::parent)
    {
        dirs.push(legacy_coordination_dir(repo_root));
    }
    dirs = dirs
        .into_iter()
        .map(|dir| dunce::canonicalize(&dir).unwrap_or(dir))
        .collect();
    dirs.sort();
    dirs.dedup();
    dirs
}

fn prepare_coordination_read_root(worktree_root: &Path) -> Result<PreparedCoordinationRoot> {
    let repo_root = coordination_repo_root(worktree_root);
    let path = if let Some(repo_root) = repo_root.as_deref() {
        let project_dir = gwt_project_dir_for_repo_path(repo_root).join("coordination");
        if !coordination_migration_marker_path(&project_dir).exists() {
            let legacy_dirs =
                discover_legacy_coordination_dirs_with_repo_root(worktree_root, Some(repo_root));
            migrate_legacy_coordination_dirs(&project_dir, &legacy_dirs)?;
        }
        project_dir
    } else {
        legacy_coordination_dir(worktree_root)
    };
    prepare_coordination_read_root_at(path)
}

fn prepare_coordination_read_root_at(path: PathBuf) -> Result<PreparedCoordinationRoot> {
    std::fs::create_dir_all(&path)?;
    ensure_segment_storage(&path)?;
    let manifest = load_event_manifest_from_dir(&path)?;
    Ok(PreparedCoordinationRoot { path, manifest })
}

fn migrate_legacy_coordination_dirs(project_dir: &Path, legacy_dirs: &[PathBuf]) -> Result<()> {
    if coordination_migration_marker_path(project_dir).exists() {
        return Ok(());
    }

    std::fs::create_dir_all(project_dir)?;
    let event_path = project_dir.join(EVENTS_FILE_NAME);
    let mut events = if event_path.exists() {
        load_legacy_board_events_from_path(&event_path)?
    } else {
        Vec::new()
    };
    let mut consumed_dirs = Vec::new();

    for legacy_dir in legacy_dirs {
        if legacy_dir == project_dir || !legacy_dir.exists() {
            continue;
        }
        let legacy_event_path = legacy_dir.join(EVENTS_FILE_NAME);
        if !legacy_event_path.exists() {
            continue;
        }
        events.extend(load_legacy_board_events_from_path(&legacy_event_path)?);
        consumed_dirs.push(legacy_dir.clone());
    }

    if !events.is_empty() {
        events.sort_by_key(coordination_event_timestamp);
        write_events_to_path(&event_path, &events)?;
        let snapshot = rebuild_snapshot_from_events(&event_path)?;
        write_atomic_json(
            &project_dir.join(BOARD_PROJECTION_FILE_NAME),
            &snapshot.board,
        )?;
    }

    for legacy_dir in consumed_dirs {
        std::fs::remove_dir_all(legacy_dir)?;
    }
    std::fs::write(coordination_migration_marker_path(project_dir), b"complete")?;
    Ok(())
}

fn migrate_legacy_event_log_to_segments(coordination_root: &Path) -> Result<()> {
    if coordination_events_manifest_path_from_root(coordination_root).exists() {
        return Ok(());
    }

    std::fs::create_dir_all(coordination_root)?;
    let legacy_events_path = coordination_legacy_events_path_from_root(coordination_root);
    let mut events = if legacy_events_path.exists() {
        load_legacy_board_events_from_path(&legacy_events_path)?
    } else {
        Vec::new()
    };
    events.sort_by_key(coordination_event_timestamp);
    write_events_to_segments(coordination_root, &events, EVENT_SEGMENT_MAX_BYTES)?;
    if legacy_events_path.exists() {
        std::fs::remove_file(legacy_events_path)?;
    }
    let snapshot = rebuild_snapshot_from_segments_root(coordination_root)?;
    write_atomic_json(
        &coordination_root.join(BOARD_PROJECTION_FILE_NAME),
        &snapshot.board,
    )?;
    Ok(())
}

fn write_events_to_segments(
    coordination_root: &Path,
    events: &[CoordinationEvent],
    max_segment_bytes: u64,
) -> Result<EventSegmentManifest> {
    let segments_dir = coordination_events_segments_dir_from_root(coordination_root);
    if segments_dir.exists() {
        std::fs::remove_dir_all(&segments_dir)?;
    }
    std::fs::create_dir_all(&segments_dir)?;
    let mut manifest = initial_event_manifest();
    File::create(segments_dir.join(&manifest.active_segment))?;
    write_event_manifest(coordination_root, &manifest)?;

    for event in events {
        append_event_to_segments_root(coordination_root, event, max_segment_bytes)?;
    }
    manifest = load_event_manifest_from_dir(coordination_root)?;
    Ok(manifest)
}

#[cfg(test)]
fn append_event_to_segments(
    worktree_root: &Path,
    event: &CoordinationEvent,
    max_segment_bytes: u64,
) -> Result<EventSegmentManifest> {
    let coordination_root = coordination_dir(worktree_root);
    append_event_to_segments_root(&coordination_root, event, max_segment_bytes)
}

fn append_event_to_segments_root(
    coordination_root: &Path,
    event: &CoordinationEvent,
    max_segment_bytes: u64,
) -> Result<EventSegmentManifest> {
    match append_event_to_segments_root_outcome(coordination_root, event, max_segment_bytes)? {
        EventAppendOutcome::ManifestUpdated(manifest) => Ok(manifest),
        EventAppendOutcome::CommittedWithoutManifest { error } => Err(GwtError::Other(error)),
    }
}

fn append_event_to_segments_root_outcome(
    coordination_root: &Path,
    event: &CoordinationEvent,
    max_segment_bytes: u64,
) -> Result<EventAppendOutcome> {
    ensure_segment_storage(coordination_root)?;
    let segments_dir = coordination_events_segments_dir_from_root(coordination_root);
    repair_unfinished_event(&segments_dir)?;
    let mut manifest = load_event_manifest_from_dir(coordination_root)?;
    let event_bytes = serialized_event_line(event)?;

    if manifest.segments.is_empty() {
        manifest = initial_event_manifest();
        File::create(segments_dir.join(&manifest.active_segment))?;
    }

    let active_index = manifest
        .segments
        .iter()
        .position(|segment| segment.file == manifest.active_segment)
        .unwrap_or(manifest.segments.len() - 1);

    let active_bytes = manifest.segments[active_index].bytes;
    if manifest.segments[active_index].entries > 0
        && active_bytes + event_bytes.len() as u64 > max_segment_bytes
    {
        let next_file = segment_file_name(manifest.segments.len() + 1);
        manifest.active_segment = next_file.clone();
        manifest.segments.push(EventSegmentMeta {
            file: next_file.clone(),
            entries: 0,
            bytes: 0,
            first_created_at: None,
            last_created_at: None,
            max_updated_at: None,
            first_entry_id: None,
            last_entry_id: None,
        });
        File::create(segments_dir.join(next_file))?;
    }

    let active_index = manifest
        .segments
        .iter()
        .position(|segment| segment.file == manifest.active_segment)
        .unwrap_or(manifest.segments.len() - 1);
    let active_path = segments_dir.join(&manifest.active_segment);
    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .open(&active_path)?;
    file.write_all(&event_bytes)?;
    file.sync_all()?;

    update_segment_meta(
        &mut manifest.segments[active_index],
        event,
        event_bytes.len() as u64,
    );
    manifest.updated_at = UtcTimestamp::now();
    Ok(match write_event_manifest(coordination_root, &manifest) {
        Ok(()) => EventAppendOutcome::ManifestUpdated(manifest),
        Err(error) => EventAppendOutcome::CommittedWithoutManifest {
            error: format!(
                "Board event was committed but its segment manifest refresh failed: {error}"
            ),
        },
    })
}

/// Finish the last segment before the next event is appended behind it. A
/// writer that stopped midway (power loss, full disk) leaves a last line
/// without its newline. A whole event gets the newline. A cut one was never
/// reported as posted, so it is dropped; behind another event it would make
/// the whole Board unreadable.
fn repair_unfinished_event(segments_dir: &Path) -> Result<()> {
    let Some(path) = std::fs::read_dir(segments_dir)?
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|value| value == "jsonl"))
        .max()
    else {
        return Ok(());
    };
    let mut file = OpenOptions::new().read(true).write(true).open(&path)?;
    let length = file.metadata()?.len();
    if length == 0 {
        return Ok(());
    }
    let mut last = [0];
    file.seek(SeekFrom::End(-1))?;
    file.read_exact(&mut last)?;
    if last[0] == b'\n' {
        return Ok(());
    }
    let bytes = std::fs::read(&path)?;
    let start = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |index| index + 1);
    if serde_json::from_slice::<CoordinationEvent>(&bytes[start..]).is_ok() {
        file.seek(SeekFrom::End(0))?;
        file.write_all(b"\n")?;
    } else {
        tracing::warn!(
            path = %path.display(),
            dropped_bytes = bytes.len() - start,
            "dropped a Board event whose write never finished"
        );
        file.set_len(start as u64)?;
    }
    file.sync_all()?;
    Ok(())
}

fn serialized_event_line(event: &CoordinationEvent) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(event).map_err(json_error)?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn update_segment_meta(segment: &mut EventSegmentMeta, event: &CoordinationEvent, bytes: u64) {
    segment.entries += 1;
    segment.bytes += bytes;
    let CoordinationEvent::MessageAppended { entry } = event;
    if segment.first_created_at.is_none() {
        segment.first_created_at = Some(entry.created_at);
        segment.first_entry_id = Some(entry.id.clone());
    }
    segment.last_created_at = Some(entry.created_at);
    segment.max_updated_at = Some(
        segment
            .max_updated_at
            .map_or(entry.updated_at, |current| current.max(entry.updated_at)),
    );
    segment.last_entry_id = Some(entry.id.clone());
}

#[cfg(test)]
fn load_event_manifest(worktree_root: &Path) -> Result<EventSegmentManifest> {
    ensure_repo_local_files(worktree_root)?;
    load_event_manifest_from_dir(&coordination_dir(worktree_root))
}

fn load_event_manifest_from_dir(coordination_root: &Path) -> Result<EventSegmentManifest> {
    let path = coordination_events_manifest_path_from_root(coordination_root);
    let manifest: EventSegmentManifest = load_json_or_default(&path)?;
    if event_manifest_needs_rebuild(coordination_root, &manifest)? {
        rebuild_event_manifest_from_segments(coordination_root)
    } else {
        Ok(manifest)
    }
}

fn load_and_repair_event_manifest_locked(coordination_root: &Path) -> Result<EventSegmentManifest> {
    let path = coordination_events_manifest_path_from_root(coordination_root);
    let manifest: EventSegmentManifest = load_json_or_default(&path)?;
    if !event_manifest_needs_rebuild(coordination_root, &manifest)? {
        return Ok(manifest);
    }
    let repaired = rebuild_event_manifest_from_segments(coordination_root)?;
    write_event_manifest(coordination_root, &repaired)?;
    Ok(repaired)
}

fn event_manifest_needs_rebuild(
    coordination_root: &Path,
    manifest: &EventSegmentManifest,
) -> Result<bool> {
    if manifest.version == 0
        || manifest.segments.is_empty()
        || manifest
            .segments
            .iter()
            .any(|segment| segment.entries > 0 && segment.max_updated_at.is_none())
    {
        return Ok(true);
    }
    let segments_dir = coordination_events_segments_dir_from_root(coordination_root);
    let mut stored_files = manifest
        .segments
        .iter()
        .map(|segment| segment.file.as_str())
        .collect::<Vec<_>>();
    stored_files.sort_unstable();
    let mut actual_files = if segments_dir.exists() {
        std::fs::read_dir(&segments_dir)?
            .filter_map(std::result::Result::ok)
            .filter_map(|entry| {
                let path = entry.path();
                (path.extension().and_then(|value| value.to_str()) == Some("jsonl"))
                    .then(|| entry.file_name())
            })
            .filter_map(|name| name.to_str().map(str::to_string))
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    actual_files.sort_unstable();
    if stored_files != actual_files.iter().map(String::as_str).collect::<Vec<_>>() {
        return Ok(true);
    }
    for segment in &manifest.segments {
        let actual_bytes = segments_dir.join(&segment.file).metadata()?.len();
        if actual_bytes != segment.bytes {
            return Ok(true);
        }
    }
    Ok(false)
}

fn legacy_event_log_needs_import(coordination_root: &Path) -> Result<bool> {
    let legacy_path = coordination_legacy_events_path_from_root(coordination_root);
    if !legacy_path.exists() {
        return Ok(false);
    }
    Ok(legacy_path.metadata()?.len() > 0)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct ExactLegacyImportJournal {
    version: u32,
    source_digest: String,
    target_digest: String,
    target_file: String,
    entries: usize,
}

fn import_late_legacy_event_log_locked(coordination_root: &Path) -> Result<bool> {
    let legacy_path = coordination_legacy_events_path_from_root(coordination_root);
    if !legacy_path.exists() {
        return Ok(false);
    }

    let mut legacy_events = load_legacy_board_events_from_path(&legacy_path)?;
    legacy_events.sort_by_key(coordination_event_timestamp);
    let mut seen_entry_ids = load_board_entries_from_segments_root(coordination_root)?
        .into_iter()
        .map(|entry| entry.id)
        .collect::<HashSet<_>>();
    let mut imported = false;
    for event in legacy_events {
        let entry_id = coordination_event_entry_id(&event).to_string();
        if !seen_entry_ids.insert(entry_id) {
            continue;
        }
        match append_event_to_segments_root_outcome(
            coordination_root,
            &event,
            EVENT_SEGMENT_MAX_BYTES,
        )? {
            EventAppendOutcome::ManifestUpdated(_) => {}
            EventAppendOutcome::CommittedWithoutManifest { error } => {
                return Err(GwtError::Other(error));
            }
        }
        imported = true;
    }
    std::fs::remove_file(legacy_path)?;
    Ok(imported)
}

fn import_late_legacy_event_log_exact_locked(coordination_root: &Path) -> Result<bool> {
    import_late_legacy_event_log_exact_transaction_locked(coordination_root)
}

// Exact import is a small durable bulk transaction. The fixed inflight name
// makes a pre-journal rename recoverable; the journal identifies the one
// dedicated segment that may be replayed without collapsing genuine duplicate
// occurrences from the source or pre-existing history.
fn import_late_legacy_event_log_exact_transaction_locked(coordination_root: &Path) -> Result<bool> {
    let legacy_path = coordination_legacy_events_path_from_root(coordination_root);
    let inflight_path = exact_legacy_import_inflight_path(coordination_root);
    let journal_path = exact_legacy_import_journal_path(coordination_root);
    let mut imported = false;

    loop {
        let journal_exists = journal_path.try_exists()?;
        let inflight_exists = inflight_path.try_exists()?;
        if !journal_exists && !inflight_exists {
            if !legacy_path.try_exists()? {
                return Ok(imported);
            }
            std::fs::rename(&legacy_path, &inflight_path)?;
            sync_coordination_directory(coordination_root)?;
        }

        let journal = if journal_path.try_exists()? {
            load_exact_legacy_import_journal(&journal_path)?
        } else {
            prepare_exact_legacy_import_journal(coordination_root, &inflight_path, &journal_path)?
        };
        validate_exact_legacy_import_target_file(&journal.target_file)?;

        let segments_dir = coordination_events_segments_dir_from_root(coordination_root);
        std::fs::create_dir_all(&segments_dir)?;
        let target_path = segments_dir.join(&journal.target_file);
        let source_target_bytes = if inflight_path.try_exists()? {
            Some(exact_legacy_import_target_bytes(&inflight_path, &journal)?)
        } else {
            None
        };
        if target_path.try_exists()? {
            verify_exact_legacy_import_target(&target_path, &journal)?;
        } else {
            let target_bytes = source_target_bytes.as_deref().ok_or_else(|| {
                GwtError::Other(
                    "exact Board legacy import target and source are missing".to_string(),
                )
            })?;
            publish_exact_legacy_import_target(&segments_dir, &target_path, target_bytes)?;
        }
        seal_exact_legacy_import_target(&segments_dir, &journal.target_file)?;
        sync_exact_legacy_target_directory(&segments_dir)?;

        remove_exact_legacy_import_inflight(&inflight_path)?;
        sync_coordination_directory(coordination_root)?;
        std::fs::remove_file(&journal_path)?;
        sync_exact_legacy_journal_cleanup_directory(coordination_root)?;
        imported = true;
    }
}

fn exact_legacy_import_inflight_path(coordination_root: &Path) -> PathBuf {
    coordination_root.join(EXACT_LEGACY_IMPORT_INFLIGHT_FILE_NAME)
}

fn exact_legacy_import_journal_path(coordination_root: &Path) -> PathBuf {
    coordination_root.join(EXACT_LEGACY_IMPORT_JOURNAL_FILE_NAME)
}

fn exact_legacy_import_transaction_pending(coordination_root: &Path) -> Result<bool> {
    Ok(
        exact_legacy_import_inflight_path(coordination_root).try_exists()?
            || exact_legacy_import_journal_path(coordination_root).try_exists()?,
    )
}

fn prepare_exact_legacy_import_journal(
    coordination_root: &Path,
    inflight_path: &Path,
    journal_path: &Path,
) -> Result<ExactLegacyImportJournal> {
    if !inflight_path.is_file() {
        return Err(GwtError::Other(
            "exact Board legacy import source is missing".to_string(),
        ));
    }
    let source_bytes = std::fs::read(inflight_path)?;
    let events = sorted_legacy_events(inflight_path)?;
    let target_bytes = serialized_event_lines(&events)?;
    let journal = ExactLegacyImportJournal {
        version: EXACT_LEGACY_IMPORT_JOURNAL_VERSION,
        source_digest: exact_import_digest(&source_bytes),
        target_digest: exact_import_digest(&target_bytes),
        target_file: next_exact_legacy_import_segment_file(coordination_root)?,
        entries: events.len(),
    };
    write_atomic_json(journal_path, &journal)?;
    sync_coordination_directory(coordination_root)?;
    Ok(journal)
}

fn load_exact_legacy_import_journal(path: &Path) -> Result<ExactLegacyImportJournal> {
    let raw = std::fs::read(path)?;
    let journal: ExactLegacyImportJournal = serde_json::from_slice(&raw).map_err(json_error)?;
    if journal.version != EXACT_LEGACY_IMPORT_JOURNAL_VERSION {
        return Err(GwtError::Other(
            "unsupported exact Board legacy import journal version".to_string(),
        ));
    }
    Ok(journal)
}

fn exact_legacy_import_target_bytes(
    inflight_path: &Path,
    journal: &ExactLegacyImportJournal,
) -> Result<Vec<u8>> {
    if !inflight_path.is_file() {
        return Err(GwtError::Other(
            "exact Board legacy import target and source are missing".to_string(),
        ));
    }
    let source_bytes = std::fs::read(inflight_path)?;
    if exact_import_digest(&source_bytes) != journal.source_digest {
        return Err(GwtError::Other(
            "exact Board legacy import source digest mismatch".to_string(),
        ));
    }
    let events = sorted_legacy_events(inflight_path)?;
    if events.len() != journal.entries {
        return Err(GwtError::Other(
            "exact Board legacy import source entry count mismatch".to_string(),
        ));
    }
    let target_bytes = serialized_event_lines(&events)?;
    if exact_import_digest(&target_bytes) != journal.target_digest {
        return Err(GwtError::Other(
            "exact Board legacy import target digest mismatch".to_string(),
        ));
    }
    Ok(target_bytes)
}

fn verify_exact_legacy_import_target(
    target_path: &Path,
    journal: &ExactLegacyImportJournal,
) -> Result<()> {
    let target_bytes = std::fs::read(target_path)?;
    if exact_import_digest(&target_bytes) != journal.target_digest {
        return Err(GwtError::Other(
            "exact Board legacy import published target digest mismatch".to_string(),
        ));
    }
    let events = load_events_from_path(target_path)?;
    if events.len() != journal.entries {
        return Err(GwtError::Other(
            "exact Board legacy import published target entry count mismatch".to_string(),
        ));
    }
    Ok(())
}

fn sorted_legacy_events(path: &Path) -> Result<Vec<CoordinationEvent>> {
    let mut events = load_legacy_board_events_from_path(path)?;
    events.sort_by_key(coordination_event_timestamp);
    Ok(events)
}

fn serialized_event_lines(events: &[CoordinationEvent]) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for event in events {
        bytes.extend(serialized_event_line(event)?);
    }
    Ok(bytes)
}

fn exact_import_digest(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

fn next_exact_legacy_import_segment_file(coordination_root: &Path) -> Result<String> {
    let segments_dir = coordination_events_segments_dir_from_root(coordination_root);
    std::fs::create_dir_all(&segments_dir)?;
    let max_index = std::fs::read_dir(&segments_dir)?
        .filter_map(std::result::Result::ok)
        .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
        .filter_map(|name| {
            name.strip_suffix(".jsonl")
                .and_then(|stem| stem.parse::<usize>().ok())
        })
        .max()
        .unwrap_or(0);
    let next_index = max_index
        .checked_add(1)
        .ok_or_else(|| GwtError::Other("Board event segment index overflow".to_string()))?;
    Ok(segment_file_name(next_index))
}

fn validate_exact_legacy_import_target_file(file: &str) -> Result<()> {
    let Some(stem) = file.strip_suffix(".jsonl") else {
        return Err(GwtError::Other(
            "invalid exact Board legacy import target".to_string(),
        ));
    };
    let index = stem
        .parse::<usize>()
        .map_err(|_| GwtError::Other("invalid exact Board legacy import target".to_string()))?;
    if index == 0 || segment_file_name(index) != file {
        return Err(GwtError::Other(
            "invalid exact Board legacy import target".to_string(),
        ));
    }
    Ok(())
}

fn seal_exact_legacy_import_target(segments_dir: &Path, target_file: &str) -> Result<()> {
    let target_index = target_file
        .strip_suffix(".jsonl")
        .and_then(|stem| stem.parse::<usize>().ok())
        .ok_or_else(|| GwtError::Other("invalid exact Board legacy import target".to_string()))?;
    let successor_index = target_index
        .checked_add(1)
        .ok_or_else(|| GwtError::Other("Board event segment index overflow".to_string()))?;
    let successor_path = segments_dir.join(segment_file_name(successor_index));
    if successor_path.try_exists()? {
        if !successor_path.is_file() {
            return Err(GwtError::Other(
                "invalid exact Board legacy import successor".to_string(),
            ));
        }
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(successor_path)?
            .sync_all()?;
    } else {
        let successor = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(successor_path)?;
        successor.sync_all()?;
    }
    Ok(())
}

fn publish_exact_legacy_import_target(
    segments_dir: &Path,
    target_path: &Path,
    bytes: &[u8],
) -> Result<()> {
    #[cfg(test)]
    if FAIL_NEXT_EXACT_LEGACY_TARGET_PUBLISH.with(|fail| fail.replace(false)) {
        return Err(GwtError::Other(
            "injected exact legacy target publish failure".to_string(),
        ));
    }
    let temp_path = segments_dir.join(format!(
        ".exact-import.tmp-{}-{}",
        std::process::id(),
        Uuid::new_v4()
    ));
    let publish_result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::hard_link(&temp_path, target_path)?;
        Ok(())
    })();
    let _ = std::fs::remove_file(&temp_path);
    publish_result
}

fn sync_exact_legacy_target_directory(path: &Path) -> Result<()> {
    #[cfg(test)]
    if FAIL_EXACT_LEGACY_TARGET_DIR_SYNCS.with(|remaining| {
        let current = remaining.get();
        if current == 0 {
            false
        } else {
            remaining.set(current - 1);
            true
        }
    }) {
        return Err(GwtError::Other(
            "injected exact legacy target directory sync failure".to_string(),
        ));
    }
    sync_coordination_directory(path)
}

fn sync_exact_legacy_journal_cleanup_directory(path: &Path) -> Result<()> {
    #[cfg(test)]
    if FAIL_NEXT_EXACT_LEGACY_JOURNAL_CLEANUP_DIR_SYNC.with(|fail| fail.replace(false)) {
        return Err(GwtError::Other(
            "injected exact legacy journal cleanup directory sync failure".to_string(),
        ));
    }
    sync_coordination_directory(path)
}

fn remove_exact_legacy_import_inflight(path: &Path) -> Result<()> {
    #[cfg(test)]
    if FAIL_NEXT_EXACT_LEGACY_CLEANUP.with(|fail| fail.replace(false)) {
        return Err(GwtError::Other(
            "injected exact legacy cleanup failure".to_string(),
        ));
    }
    if path.try_exists()? {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

#[cfg(unix)]
fn sync_coordination_directory(path: &Path) -> Result<()> {
    File::open(path)?.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
fn sync_coordination_directory(_path: &Path) -> Result<()> {
    // Match the repository's existing durable-writer compatibility boundary:
    // Rust does not expose a portable directory fsync on non-Unix platforms.
    // File contents are still synced before atomic publication.
    Ok(())
}

fn projection_needs_rebuild(projection: &BoardProjection, manifest: &EventSegmentManifest) -> bool {
    let total_entries = manifest.total_entries();
    let expected_entries = total_entries.min(HOT_PROJECTION_ENTRY_LIMIT);
    if projection.total_entries != total_entries {
        return true;
    }
    if projection.entries.len() != expected_entries {
        return true;
    }
    if projection.has_more_before != (total_entries > projection.entries.len()) {
        return true;
    }
    if projection.oldest_entry_id != projection.entries.first().map(|entry| entry.id.clone()) {
        return true;
    }
    if projection.newest_entry_id != projection.entries.last().map(|entry| entry.id.clone()) {
        return true;
    }
    if let Some((last_appended_entry_id, last_appended_created_at)) = manifest
        .segments
        .iter()
        .rev()
        .find(|segment| segment.entries > 0)
        .and_then(|segment| {
            Some((
                segment.last_entry_id.as_deref()?,
                segment.last_created_at.as_ref()?,
            ))
        })
    {
        let last_append_should_be_hot = projection
            .entries
            .first()
            .is_some_and(|oldest| last_appended_created_at >= &oldest.created_at);
        if last_append_should_be_hot
            && !projection
                .entries
                .iter()
                .any(|entry| entry.id == last_appended_entry_id)
        {
            return true;
        }
    }
    false
}

fn write_event_manifest(coordination_root: &Path, manifest: &EventSegmentManifest) -> Result<()> {
    #[cfg(test)]
    if FAIL_NEXT_EVENT_MANIFEST_WRITE.with(|fail| fail.replace(false)) {
        return Err(GwtError::Other(
            "injected event manifest write failure".to_string(),
        ));
    }
    write_atomic_json(
        &coordination_events_manifest_path_from_root(coordination_root),
        manifest,
    )
}

fn load_board_entries_from_segments_root(coordination_root: &Path) -> Result<Vec<BoardEntry>> {
    let manifest = load_event_manifest_from_dir(coordination_root)?;
    let segments_dir = coordination_events_segments_dir_from_root(coordination_root);
    let mut entries = Vec::new();
    for segment in manifest.segments {
        let path = segments_dir.join(segment.file);
        if !path.exists() {
            continue;
        }
        for event in load_events_from_path(&path)? {
            let CoordinationEvent::MessageAppended { entry } = event;
            entries.push(entry);
        }
    }
    entries.sort_by_key(|entry| entry.created_at);
    Ok(entries)
}

fn load_events_from_path(path: &Path) -> Result<Vec<CoordinationEvent>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let file = OpenOptions::new().read(true).open(path)?;
    let mut reader = BufReader::new(file);
    let mut events = Vec::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        loop {
            crate::operation_deadline::ensure_remaining("Board event read")?;
            let available = reader.fill_buf()?;
            if available.is_empty() {
                break;
            }
            let consumed = available
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(available.len(), |index| index + 1);
            line.extend_from_slice(&available[..consumed]);
            reader.consume(consumed);
            if line.last() == Some(&b'\n') {
                break;
            }
        }
        if line.is_empty() {
            break;
        }
        crate::operation_deadline::ensure_remaining("Board event decode")?;
        // An unfinished last line is a write in progress or one that never
        // completed. It is no event yet, and must not hide the ones before it.
        if line.last() != Some(&b'\n')
            && serde_json::from_slice::<CoordinationEvent>(&line).is_err()
        {
            tracing::warn!(path = %path.display(), "skipped an unfinished Board event");
            break;
        }
        let line = std::str::from_utf8(&line).map_err(|error| {
            GwtError::Other(format!(
                "invalid UTF-8 in Board event log {}: {error}",
                path.display()
            ))
        })?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut event: CoordinationEvent = serde_json::from_str(trimmed).map_err(json_error)?;
        crate::operation_deadline::ensure_remaining("Board event decode")?;
        #[cfg(test)]
        PROMPT_BOARD_READ_TEST_COUNTERS.with(|counters| {
            counters.borrow_mut().event_decodes += 1;
        });
        normalize_coordination_event(&mut event);
        events.push(event);
    }
    Ok(events)
}

fn load_legacy_board_events_from_path(path: &Path) -> Result<Vec<CoordinationEvent>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let file = OpenOptions::new().read(true).open(path)?;
    let reader = BufReader::new(file);
    let mut events = Vec::new();
    for line in reader.lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let value: serde_json::Value = serde_json::from_str(trimmed).map_err(json_error)?;
        let event_type = value
            .get("type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        match event_type {
            "message_appended" | "board_post" => {
                let mut event: CoordinationEvent =
                    serde_json::from_value(value).map_err(json_error)?;
                normalize_coordination_event(&mut event);
                events.push(event);
            }
            _ => continue,
        }
    }
    Ok(events)
}

fn normalize_coordination_event(event: &mut CoordinationEvent) {
    match event {
        CoordinationEvent::MessageAppended { entry } => {
            entry.normalize_audience();
            entry.normalize_recovery_origin();
        }
    }
}

fn write_events_to_path(path: &Path, events: &[CoordinationEvent]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| GwtError::Other(format!("path has no parent: {}", path.display())))?;
    std::fs::create_dir_all(parent)?;
    let tmp_path = parent.join(format!(
        ".{}.tmp-{}-{}",
        path.file_name()
            .and_then(|value| value.to_str())
            .unwrap_or(EVENTS_FILE_NAME),
        std::process::id(),
        Uuid::new_v4()
    ));
    {
        let mut file = File::create(&tmp_path)?;
        for event in events {
            serde_json::to_writer(&mut file, event).map_err(json_error)?;
            file.write_all(b"\n")?;
        }
        file.sync_all()?;
    }
    replace_path_with_temp(path, &tmp_path)
}

fn coordination_event_timestamp(event: &CoordinationEvent) -> UtcTimestamp {
    match event {
        CoordinationEvent::MessageAppended { entry } => entry.created_at,
    }
}

fn coordination_event_entry_id(event: &CoordinationEvent) -> &str {
    match event {
        CoordinationEvent::MessageAppended { entry } => &entry.id,
    }
}

fn write_atomic_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(json_error)?;
    write_atomic_with_durability(path, &bytes, CoordinationDurability::FlushToDevice)
}

/// Like [`write_atomic_json`] but without waiting for the storage device.
///
/// Issue #3777: `sync_all` is the only device-blocking call in the write, and
/// every ballooning stage in the Windows p95 failures was a durable write while
/// no read or pure-compute stage ever was. Reserve this for state the next
/// event rewrites anyway; the rename still publishes the file whole.
fn write_atomic_json_unflushed<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(json_error)?;
    write_atomic_with_durability(path, &bytes, CoordinationDurability::RenameOnly)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CoordinationDurability {
    FlushToDevice,
    RenameOnly,
}

fn write_atomic_with_durability(
    path: &Path,
    bytes: &[u8],
    durability: CoordinationDurability,
) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| GwtError::Other(format!("path has no parent: {}", path.display())))?;
    std::fs::create_dir_all(parent)?;
    let tmp_path = parent.join(format!(
        ".{}.tmp-{}-{}",
        path.file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("coordination"),
        std::process::id(),
        Uuid::new_v4()
    ));
    {
        let mut file = File::create(&tmp_path)?;
        file.write_all(bytes)?;
        file.write_all(b"\n")?;
        if durability == CoordinationDurability::FlushToDevice {
            file.sync_all()?;
        }
    }
    replace_path_with_temp(path, &tmp_path)
}

// The retry schedule only runs on Windows; the unit tests below keep it
// honest on every platform, so the non-Windows build keeps the definitions
// without complaining that nothing calls them.
/// Longest a single atomic-replace retry may sleep.
#[cfg_attr(not(windows), allow(dead_code))]
const REPLACE_RETRY_MAX_DELAY: Duration = Duration::from_millis(25);
/// Longest the whole retry schedule may sleep when no ambient deadline applies.
#[cfg_attr(not(windows), allow(dead_code))]
const REPLACE_RETRY_MAX_TOTAL: Duration = Duration::from_millis(500);

/// Backoff delays for retrying an atomic replace, newest-first and never
/// summing past `budget`.
///
/// Issue #3777: this used to be a flat 25ms repeated 20 times. A sharing
/// violation that cleared in a few milliseconds still cost a full 25ms, and a
/// contended `reminders` write measured 111.8ms on Windows against 5-6ms for
/// the sibling atomic writes that have no retry loop at all — four sleeps'
/// worth. UserPromptSubmit runs its whole hook under a 200ms deadline, so the
/// schedule starts at 1ms and stops at whatever budget the caller has left.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn replace_retry_delays(budget: Duration) -> impl Iterator<Item = Duration> {
    let mut remaining = budget;
    let mut delay = Duration::from_millis(1);
    std::iter::from_fn(move || {
        if remaining.is_zero() {
            return None;
        }
        let next = delay.min(remaining);
        remaining -= next;
        delay = (delay * 2).min(REPLACE_RETRY_MAX_DELAY);
        Some(next)
    })
}

/// The retry budget for one atomic replace: whatever the ambient operation
/// deadline leaves, capped so a caller without a deadline still gives up.
#[cfg_attr(any(not(windows), test), allow(dead_code))]
pub(crate) fn replace_retry_budget() -> Duration {
    let ceiling = REPLACE_RETRY_MAX_TOTAL;
    match crate::operation_deadline::current() {
        Some(deadline) => deadline
            .saturating_duration_since(std::time::Instant::now())
            .min(ceiling),
        None => ceiling,
    }
}

fn replace_path_with_temp(path: &Path, tmp_path: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        let mut delays = replace_retry_delays(replace_retry_budget());
        loop {
            match try_replace_path_with_temp(path, tmp_path) {
                Ok(()) => return Ok(()),
                Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                    let Some(delay) = delays.next() else {
                        return Err(err.into());
                    };
                    std::thread::sleep(delay);
                }
                Err(err) => return Err(err.into()),
            }
        }
    }

    #[cfg(not(windows))]
    {
        try_replace_path_with_temp(path, tmp_path)?;
        Ok(())
    }
}

/// Replace `path` with `tmp_path`.
///
/// Issue #3777: this used to unlink `path` first on Windows. That is both
/// unnecessary — `fs::rename` maps to `MoveFileExW` with
/// `MOVEFILE_REPLACE_EXISTING`, and the sibling atomic writers in
/// `gwt_github::cache` and `gwt-agent` overwrite the same way on Windows all
/// day — and harmful: it opened a window where the file did not exist at all,
/// and the extra unlink is what kept losing the race with a concurrent reader
/// and driving the retry loop above.
fn try_replace_path_with_temp(path: &Path, tmp_path: &Path) -> std::io::Result<()> {
    std::fs::rename(tmp_path, path)
}

fn json_error(err: serde_json::Error) -> GwtError {
    GwtError::Other(err.to_string())
}

// --- Phase 8.1: diff-injection / reminders sidecar APIs ---

/// Per-agent-session reminder state persisted at
/// `~/.gwt/projects/<hash>/coordination/reminders/<agent-session-id>.json`.
///
/// Owned by the `board-reminder` hook; not part of the shared Board projection.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemindersState {
    #[serde(default)]
    pub last_injected_at: Option<UtcTimestamp>,
    #[serde(default)]
    pub board_log_cursor: Option<PromptBoardCursor>,
    #[serde(default)]
    pub last_own_status_checked_at: Option<UtcTimestamp>,
    #[serde(default)]
    pub last_own_status_at: Option<UtcTimestamp>,
    #[serde(default)]
    pub last_reminded_kind: HashMap<String, UtcTimestamp>,
    /// SPEC-2359 Phase U-9 (FR-178): the `title_summary` value observed
    /// on the most recent UserPromptSubmit. Used to detect stale titles
    /// after the agent has set a non-empty value but has not updated it
    /// while phase / activity continues to drift.
    #[serde(default)]
    pub last_title_summary_seen: Option<String>,
    /// Number of consecutive UserPromptSubmit turns observed with the
    /// same `title_summary`. Reset to 0 when the title changes.
    #[serde(default)]
    pub unchanged_turn_count: u32,
    /// The `current_focus` value observed on the most recent
    /// UserPromptSubmit, used as the phase / activity drift signal.
    #[serde(default)]
    pub last_current_focus_seen: Option<String>,
    /// Sticky flag that turns true once `current_focus` changes during a
    /// window where `title_summary` is unchanged. Reset to false when
    /// the title changes.
    #[serde(default)]
    pub phase_changed_in_window: bool,
    /// Issue #2987: timestamp of the most recent memory-update reminder
    /// injection. The board-reminder hook throttles the reminder using this
    /// timestamp so it does not fire on every UserPromptSubmit turn. `None`
    /// until the reminder fires for the first time.
    #[serde(default)]
    pub last_memory_reminded_at: Option<UtcTimestamp>,
    /// SPEC-3075 follow-up: last observed cumulative progress summary. Used by
    /// the hook reminder to detect when the detail summary is missing or stale
    /// while short status/focus fields continue to change.
    #[serde(default)]
    pub last_progress_summary_seen: Option<String>,
    /// Consecutive UserPromptSubmit turns with the same progress summary.
    #[serde(default)]
    pub progress_summary_unchanged_turn_count: u32,
    /// Last observed status/focus signal paired with the progress summary.
    #[serde(default)]
    pub last_progress_focus_seen: Option<String>,
    /// Sticky drift flag for the current unchanged progress-summary window.
    #[serde(default)]
    pub progress_focus_changed_in_window: bool,
}

/// Directory that stores per-agent-session reminder sidecar files.
pub fn reminders_dir(worktree_root: &Path) -> PathBuf {
    coordination_dir(worktree_root).join("reminders")
}

fn reminders_path(worktree_root: &Path, agent_session_id: &str) -> PathBuf {
    reminders_dir(worktree_root).join(format!("{agent_session_id}.json"))
}

fn migrated_project_coordination_root(
    worktree_root: &Path,
    _repo_hash: Option<&str>,
) -> Option<PathBuf> {
    project_coordination_root_from_local_files(worktree_root)
        .filter(|root| coordination_migration_marker_path(root).is_file())
}

fn project_coordination_root_from_local_files(worktree_root: &Path) -> Option<PathBuf> {
    // A persisted Session hash can predate an origin change. Resolve the
    // current common repository from local files for both Board and sidecar
    // reads, without the git subprocess used by coordination_repo_root.
    let repository_path = worktree_root
        .ancestors()
        .find(|path| {
            path.join(".git").exists()
                || (path.join("HEAD").is_file() && path.join("config").is_file())
        })
        .unwrap_or(worktree_root);
    let common_dir = crate::repo_hash::repository_common_dir(repository_path)?;
    let repo_root = if common_dir.file_name() == Some(std::ffi::OsStr::new(".git")) {
        common_dir.parent()?
    } else {
        &common_dir
    };
    Some(gwt_project_dir_for_repo_path(repo_root).join("coordination"))
}

fn reminders_path_for_repo_hash(
    worktree_root: &Path,
    repo_hash: Option<&str>,
    agent_session_id: &str,
) -> PathBuf {
    migrated_project_coordination_root(worktree_root, repo_hash)
        .unwrap_or_else(|| coordination_dir(worktree_root))
        .join("reminders")
        .join(format!("{agent_session_id}.json"))
}

/// Load reminder state for the given agent session. Returns a default state
/// when no sidecar file exists yet.
pub fn load_reminders_state(
    worktree_root: &Path,
    agent_session_id: &str,
) -> Result<RemindersState> {
    load_json_or_default(&reminders_path(worktree_root, agent_session_id))
}

pub fn load_reminders_state_for_repo_hash(
    worktree_root: &Path,
    repo_hash: Option<&str>,
    agent_session_id: &str,
) -> Result<RemindersState> {
    load_json_or_default(&reminders_path_for_repo_hash(
        worktree_root,
        repo_hash,
        agent_session_id,
    ))
}

/// Atomically persist reminder state for the given agent session.
pub fn write_reminders_state(
    worktree_root: &Path,
    agent_session_id: &str,
    state: &RemindersState,
) -> Result<()> {
    let path = reminders_path(worktree_root, agent_session_id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    write_atomic_json(&path, state)
}

pub fn write_reminders_state_for_repo_hash(
    worktree_root: &Path,
    repo_hash: Option<&str>,
    agent_session_id: &str,
    state: &RemindersState,
) -> Result<()> {
    let path = reminders_path_for_repo_hash(worktree_root, repo_hash, agent_session_id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Issue #3777: this sidecar only throttles how often a reminder repeats and
    // the next intent boundary rewrites it, so it must not make the prompt wait
    // for the storage device.
    write_atomic_json_unflushed(&path, state)
}

/// Return Board entries whose `updated_at` is strictly later than `since`,
/// sorted chronologically (same ordering as the projection).
pub fn load_entries_since(worktree_root: &Path, since: UtcTimestamp) -> Result<Vec<BoardEntry>> {
    ensure_repo_local_files(worktree_root)?;
    let coordination_root = coordination_dir(worktree_root);
    let manifest = load_event_manifest_from_dir(&coordination_root)?;
    load_entries_since_from_prepared(
        &PreparedCoordinationRoot {
            path: coordination_root,
            manifest,
        },
        since,
    )
}

fn load_entries_since_from_prepared(
    prepared: &PreparedCoordinationRoot,
    since: UtcTimestamp,
) -> Result<Vec<BoardEntry>> {
    #[cfg(test)]
    PROMPT_BOARD_READ_TEST_COUNTERS.with(|counters| {
        counters.borrow_mut().history_materializations += 1;
    });

    let segments_dir = coordination_events_segments_dir_from_root(&prepared.path);
    let mut entries = Vec::new();
    for segment in &prepared.manifest.segments {
        if segment
            .max_updated_at
            .is_some_and(|max_updated_at| max_updated_at <= since)
        {
            continue;
        }
        let path = segments_dir.join(&segment.file);
        for event in load_events_from_path(&path)? {
            let CoordinationEvent::MessageAppended { entry } = event;
            if entry.updated_at > since {
                entries.push(entry);
            }
        }
    }
    entries.sort_by_key(|entry| entry.created_at);
    Ok(entries)
}

pub fn load_entries_since_for_scope(
    worktree_root: &Path,
    since: UtcTimestamp,
    scope: &BoardAudienceScope,
) -> Result<Vec<BoardEntry>> {
    let entries = load_entries_since(worktree_root, since)?;
    Ok(filter_board_entries_for_scope(entries, scope))
}

/// Check whether `author` has posted a message of the given `kind` within the
/// trailing `within` duration. Used by `board-reminder` for redundancy
/// suppression.
pub fn has_recent_post_by(
    worktree_root: &Path,
    author: &str,
    kind: &BoardEntryKind,
    within: time::Duration,
) -> Result<bool> {
    let threshold = UtcTimestamp::now() - within;
    Ok(load_entries_since(worktree_root, threshold)?
        .iter()
        .any(|entry| entry.author == author && entry.kind == *kind && entry.updated_at > threshold))
}

pub fn load_prompt_reminder(
    worktree_root: &Path,
    diff_since: UtcTimestamp,
    scope: &BoardAudienceScope,
    status_author: &str,
    status_kind: &BoardEntryKind,
    status_since: UtcTimestamp,
) -> Result<PromptBoardRead> {
    let prepared = prepare_coordination_read_root(worktree_root)?;
    load_prompt_reminder_from_prepared(
        &prepared,
        diff_since,
        scope,
        status_author,
        status_kind,
        status_since,
    )
}

pub fn load_prompt_reminder_for_repo_hash(
    worktree_root: &Path,
    repo_hash: Option<&str>,
    diff_since: UtcTimestamp,
    scope: &BoardAudienceScope,
    status_author: &str,
    status_kind: &BoardEntryKind,
    status_since: UtcTimestamp,
) -> Result<PromptBoardRead> {
    let prepared = migrated_project_coordination_root(worktree_root, repo_hash)
        .map(prepare_coordination_read_root_at)
        .transpose()?;
    let Some(prepared) = prepared else {
        return load_prompt_reminder(
            worktree_root,
            diff_since,
            scope,
            status_author,
            status_kind,
            status_since,
        );
    };
    load_prompt_reminder_from_prepared(
        &prepared,
        diff_since,
        scope,
        status_author,
        status_kind,
        status_since,
    )
}

fn load_prompt_reminder_from_prepared(
    prepared: &PreparedCoordinationRoot,
    diff_since: UtcTimestamp,
    scope: &BoardAudienceScope,
    status_author: &str,
    status_kind: &BoardEntryKind,
    status_since: UtcTimestamp,
) -> Result<PromptBoardRead> {
    let history_since = diff_since.min(status_since);
    let history = load_entries_since_from_prepared(prepared, history_since)?;
    Ok(PromptBoardRead::from_scoped_history(
        history,
        diff_since,
        scope,
        status_author,
        status_kind,
        status_since,
    ))
}

/// One forward page of the durable Board log, starting after an explicitly
/// acknowledged position. A page never reads the historical manifest or projection.
pub struct BoardReadPage {
    pub entries: Vec<BoardEntry>,
    pub cursor: PromptBoardCursor,
    pub has_more: bool,
}

pub fn load_board_read_page(
    worktree_root: &Path,
    cursor: PromptBoardCursor,
    limit: usize,
) -> Result<BoardReadPage> {
    const PAGE_BYTES: u64 = 128 * 1024;

    crate::operation_deadline::ensure_remaining("Board unread page")?;
    let root = project_coordination_root_from_local_files(worktree_root)
        .unwrap_or_else(|| legacy_coordination_dir(worktree_root));
    let dir = coordination_events_segments_dir_from_root(&root);
    let mut index = 1;
    let mut offset = cursor.offset;
    if let Some(segment) = cursor.segment.as_deref() {
        validate_exact_legacy_import_target_file(segment)?;
        index = segment
            .trim_end_matches(".jsonl")
            .parse()
            .expect("validated index");
    }
    let mut page = BoardReadPage {
        entries: Vec::new(),
        cursor,
        has_more: false,
    };

    // At most one rollover per page. The current file remains authoritative
    // even when the writer has not yet published the next manifest.
    for _ in 0..2 {
        let segment = segment_file_name(index);
        let mut file = match File::open(dir.join(&segment)) {
            Ok(file) => file,
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && page.cursor.segment.as_deref() != Some(segment.as_str()) =>
            {
                if index == 1 {
                    let legacy_root = legacy_coordination_dir(worktree_root);
                    if coordination_legacy_events_path_from_root(&root).try_exists()?
                        || coordination_legacy_events_path_from_root(&legacy_root).try_exists()?
                        || coordination_events_segments_dir_from_root(&legacy_root)
                            .join(initial_segment_file_name())
                            .try_exists()?
                    {
                        return Err(GwtError::Other("Board history requires migration".into()));
                    }
                }
                return Ok(page);
            }
            Err(error) => return Err(error.into()),
        };
        let len = file.metadata()?.len();
        if offset > len {
            return Err(GwtError::Other(
                "Board unread cursor is beyond the end of its segment".into(),
            ));
        }
        if offset == len {
            page.cursor = PromptBoardCursor {
                segment: Some(segment),
                offset,
            };
            index = index
                .checked_add(1)
                .ok_or_else(|| GwtError::Other("Board segment index overflow".into()))?;
            offset = 0;
            continue;
        }
        file.seek(SeekFrom::Start(offset))?;
        let mut reader = BufReader::new(file.take(PAGE_BYTES.min(len - offset)));
        let mut row = Vec::new();
        while page.entries.len() < limit {
            crate::operation_deadline::ensure_remaining("Board unread page")?;
            row.clear();
            if reader.read_until(b'\n', &mut row)? == 0 || !row.ends_with(b"\n") {
                break;
            }
            let mut event = serde_json::from_slice(&row).map_err(json_error)?;
            normalize_coordination_event(&mut event);
            let CoordinationEvent::MessageAppended { entry } = event;
            page.entries.push(entry);
            offset += row.len() as u64;
        }
        if page.entries.is_empty() {
            return Err(GwtError::Other(
                "Board unread row is incomplete or exceeds the page budget".into(),
            ));
        }
        page.cursor = PromptBoardCursor {
            segment: Some(segment),
            offset,
        };
        page.has_more = offset < reader.get_ref().get_ref().metadata()?.len()
            || dir
                .join(segment_file_name(index.saturating_add(1)))
                .try_exists()?;
        return Ok(page);
    }
    page.has_more = dir.join(segment_file_name(index)).try_exists()?;
    Ok(page)
}

/// Prompt-only bounded view. The append log is authoritative even when a
/// committed post failed to refresh the manifest or hot projection. Do not
/// invoke storage initialization or repair on this deadline-bounded path.
fn load_prompt_reminder_tail(
    worktree_root: &Path,
    repo_hash: Option<&str>,
    request: PromptBoardReadRequest<'_>,
) -> Result<PromptBoardRead> {
    crate::operation_deadline::ensure_remaining("Board prompt tail")?;
    let _ = repo_hash; // Resolve current repository identity, as sidecar reads do.
    let root = project_coordination_root_from_local_files(worktree_root)
        .unwrap_or_else(|| legacy_coordination_dir(worktree_root));
    let segments_dir = coordination_events_segments_dir_from_root(&root);
    if !segments_dir.exists() {
        if coordination_legacy_events_path_from_root(&root).exists() {
            return Err(GwtError::Other(
                "Board prompt requires legacy migration; read board.show to initialize storage"
                    .to_string(),
            ));
        }
        return Ok(PromptBoardRead {
            next_cursor: Some(PromptBoardCursor::default()),
            ..PromptBoardRead::default()
        });
    }
    // Discover actual files, including a rollover committed before the
    // manifest update. Only filenames are visited; historical rows are not.
    let mut paths = std::fs::read_dir(&segments_dir)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    paths.retain(|path| path.extension().is_some_and(|ext| ext == "jsonl"));
    paths.sort_unstable();
    let latest_segment = paths.last().cloned();
    let mut history = Vec::new();
    let mut retry = false;
    let mut next_cursor = None;
    #[cfg(test)]
    PROMPT_BOARD_READ_TEST_COUNTERS.with(|counters| {
        counters.borrow_mut().history_materializations += 1;
    });
    for path in paths.into_iter().rev() {
        let tail = load_prompt_segment_tail(
            &path,
            PROMPT_BOARD_ENTRY_LIMIT.saturating_sub(history.len()),
        )?;
        let segment = path.file_name().unwrap().to_string_lossy().into_owned();
        next_cursor.get_or_insert_with(|| PromptBoardCursor {
            segment: Some(segment.clone()),
            offset: tail.complete_offset,
        });
        history.extend(tail.entries.into_iter().map(|(entry, offset)| {
            // Timestamps are fixed before a writer reaches the append. Once
            // initialized, only the durable log position determines newness.
            let is_new = request
                .cursor
                .map_or(entry.updated_at > request.diff_since, |cursor| {
                    cursor.segment.as_deref().is_none_or(|previous| {
                        segment.as_str() > previous
                            || (segment == previous
                                && (offset > cursor.offset || cursor.offset > tail.complete_offset))
                    })
                });
            (entry, is_new)
        }));
        retry |= tail.retry;
        if history.len() >= PROMPT_BOARD_ENTRY_LIMIT {
            break;
        }
    }
    history.sort_by_key(|(entry, _)| entry.created_at);
    crate::operation_deadline::ensure_remaining("Board prompt rollover check")?;
    let latest_after_read = std::fs::read_dir(&segments_dir)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?
        .into_iter()
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .max();
    retry |= latest_after_read != latest_segment;
    let latest_own_status_at = history
        .iter()
        .filter(|(entry, _)| {
            entry.author == request.status_author && entry.kind == *request.status_kind
        })
        .map(|(entry, _)| entry.updated_at)
        .max();
    Ok(PromptBoardRead {
        recent_entries: history
            .into_iter()
            .filter(|(entry, is_new)| {
                *is_new && board_entry_visible_for_scope(entry, request.scope)
            })
            .map(|(entry, _)| entry)
            .collect(),
        has_recent_own_status: latest_own_status_at
            .is_some_and(|updated_at| updated_at > request.status_since),
        latest_own_status_at,
        retry_from_previous_cursor: retry,
        next_cursor: Some(next_cursor.unwrap_or_default()),
    })
}

struct PromptBoardSegmentTail {
    entries: Vec<(BoardEntry, u64)>,
    complete_offset: u64,
    retry: bool,
}

fn load_prompt_segment_tail(path: &Path, limit: usize) -> Result<PromptBoardSegmentTail> {
    const CHUNK_BYTES: usize = 64 * 1024;
    let mut file = File::open(path)?;
    let original_len = file.metadata()?.len();
    let mut position = original_len;
    let mut chunks = Vec::new();
    let mut newlines = 0;
    // One extra newline makes the oldest retained row complete even when the
    // first chunk starts in the middle of UTF-8 or a JSON row.
    while position > 0 && newlines <= limit {
        crate::operation_deadline::ensure_remaining("Board prompt tail read")?;
        let size = position.min(CHUNK_BYTES as u64) as usize;
        position -= size as u64;
        file.seek(SeekFrom::Start(position))?;
        let mut chunk = vec![0; size];
        file.read_exact(&mut chunk)?;
        newlines += chunk.iter().filter(|byte| **byte == b'\n').count();
        chunks.push(chunk);
    }
    chunks.reverse();
    let bytes = chunks.concat();
    let partial = bytes.last().is_some_and(|byte| *byte != b'\n');
    let start = if position == 0 {
        0
    } else {
        bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(bytes.len(), |i| i + 1)
    };
    let end = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(start, |i| i + 1);
    let complete_offset = position + end as u64;
    let mut row_end = complete_offset;
    let mut entries = Vec::new();
    for (line, offset) in bytes[start..end]
        .split_inclusive(|byte| *byte == b'\n')
        .rev()
        .map(|line| {
            let offset = row_end;
            row_end -= line.len() as u64;
            (line, offset)
        })
        .filter(|(line, _)| !line.iter().all(u8::is_ascii_whitespace))
        .take(limit)
    {
        crate::operation_deadline::ensure_remaining("Board prompt tail decode")?;
        let mut event: CoordinationEvent = serde_json::from_slice(line).map_err(json_error)?;
        normalize_coordination_event(&mut event);
        #[cfg(test)]
        PROMPT_BOARD_READ_TEST_COUNTERS.with(|counters| {
            counters.borrow_mut().event_decodes += 1;
        });
        let CoordinationEvent::MessageAppended { entry } = event;
        entries.push((entry, offset));
    }
    crate::operation_deadline::ensure_remaining("Board prompt tail decode")?;
    Ok(PromptBoardSegmentTail {
        entries,
        complete_offset,
        retry: partial || file.metadata()?.len() != original_len,
    })
}

pub fn board_entry_exists(worktree_root: &Path, entry_id: &str) -> Result<bool> {
    ensure_repo_local_files(worktree_root)?;
    Ok(find_board_entry_in_segments(&coordination_dir(worktree_root), entry_id)?.is_some())
}

/// Load one immutable Board entry by its durable id, including entries that
/// have aged out of the hot projection.
pub fn load_board_entry(worktree_root: &Path, entry_id: &str) -> Result<Option<BoardEntry>> {
    ensure_repo_local_files(worktree_root)?;
    find_board_entry_in_segments(&coordination_dir(worktree_root), entry_id)
}

fn find_board_entry_in_segments(
    coordination_root: &Path,
    entry_id: &str,
) -> Result<Option<BoardEntry>> {
    let entry_id = entry_id.trim();
    if entry_id.is_empty() {
        return Ok(None);
    }

    let manifest = load_event_manifest_from_dir(coordination_root)?;
    let segments_dir = coordination_events_segments_dir_from_root(coordination_root);
    for segment in manifest.segments.into_iter().rev() {
        let path = segments_dir.join(segment.file);
        if !path.exists() {
            continue;
        }
        for event in load_events_from_path(&path)? {
            let CoordinationEvent::MessageAppended { entry } = event;
            if entry.id == entry_id {
                return Ok(Some(entry));
            }
        }
    }
    Ok(None)
}

pub fn load_entries_before(
    worktree_root: &Path,
    before_entry_id: Option<&str>,
    limit: usize,
) -> Result<BoardHistoryPage> {
    ensure_repo_local_files(worktree_root)?;
    if limit == 0 {
        return Ok(BoardHistoryPage::default());
    }

    let entries = load_board_entries_from_segments_root(&coordination_dir(worktree_root))?;
    let cutoff = before_entry_id
        .and_then(|id| entries.iter().position(|entry| entry.id == id))
        .unwrap_or(entries.len());
    let older = &entries[..cutoff];
    let has_more_before = older.len() > limit;
    let start = older.len().saturating_sub(limit);
    Ok(BoardHistoryPage {
        entries: older[start..].to_vec(),
        has_more_before,
    })
}

pub fn load_entries_before_for_scope(
    worktree_root: &Path,
    before_entry_id: Option<&str>,
    limit: usize,
    scope: &BoardAudienceScope,
) -> Result<BoardHistoryPage> {
    if *scope == BoardAudienceScope::All {
        return load_entries_before(worktree_root, before_entry_id, limit);
    }
    ensure_repo_local_files(worktree_root)?;
    if limit == 0 {
        return Ok(BoardHistoryPage::default());
    }

    let entries = filter_board_entries_for_scope(
        load_board_entries_from_segments_root(&coordination_dir(worktree_root))?,
        scope,
    );
    let cutoff = before_entry_id
        .and_then(|id| entries.iter().position(|entry| entry.id == id))
        .unwrap_or(entries.len());
    let older = &entries[..cutoff];
    let has_more_before = older.len() > limit;
    let start = older.len().saturating_sub(limit);
    Ok(BoardHistoryPage {
        entries: older[start..].to_vec(),
        has_more_before,
    })
}

/// Recovery-delivery guarantee advertised independently from normal Board
/// posting. Remote providers remain unsupported until they can preserve the
/// deterministic identity and exact acknowledgement contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardRecoveryCapability {
    Unsupported,
    ExactAcknowledgement,
}

/// Backend that serves the coordination Board (SPEC-2959).
///
/// The trait mirrors the existing free-function read/write surface so that
/// call sites can route through a configured provider. `LocalProvider` is the
/// only implementation today and delegates to the filesystem free functions,
/// preserving current behavior exactly. A future Slack/Teams adapter
/// (Issue #2960) implements this same trait.
pub trait BoardProvider {
    /// Append a Board entry and return the refreshed snapshot.
    fn post_entry(&self, worktree_root: &Path, entry: BoardEntry) -> Result<CoordinationSnapshot>;
    /// Append a Board entry while preserving a confirmed commit when only the
    /// subsequent snapshot refresh fails.
    fn post_entry_outcome(
        &self,
        worktree_root: &Path,
        entry: BoardEntry,
    ) -> Result<BoardPostOutcome> {
        self.post_entry(worktree_root, entry)
            .map(BoardPostOutcome::Refreshed)
    }
    /// Advertise recovery-specific delivery semantics. Normal posting is
    /// intentionally independent from this capability.
    fn recovery_capability(&self) -> BoardRecoveryCapability {
        BoardRecoveryCapability::Unsupported
    }
    /// Append a recovery entry with deterministic exact acknowledgement.
    /// Providers without that guarantee fail closed before any normal post or
    /// local fallback can occur.
    fn post_recovery_entry_exact(
        &self,
        _worktree_root: &Path,
        _entry: BoardEntry,
    ) -> BoardExactAppendResult<BoardExactAppendReceipt> {
        Err(BoardExactAppendError::Unsupported)
    }

    /// Whether this provider can store a caller-supplied deterministic entry id
    /// and report back an exact acknowledgement for it (SPEC-1974 FR-069).
    ///
    /// Defaults to `false`. A provider proves the capability by implementing
    /// [`post_entry_deterministic`](Self::post_entry_deterministic) and saying
    /// so here; anything that has not is treated as unable, which is the safe
    /// direction. Callers holding a durable intent read this *before* they
    /// attempt delivery, so an unsupported Board leaves the intent pending
    /// rather than producing an acknowledgement nobody can honour.
    fn supports_deterministic_identity(&self) -> bool {
        false
    }
    /// Append under a caller-supplied deterministic identity (SPEC-1974 FR-064).
    ///
    /// The default refuses (FR-069). Appending here anyway would either
    /// duplicate the post the next time the caller retried, or acknowledge an
    /// identity the provider cannot recognize again — and falling back to the
    /// local log would report a delivery that never reached the remote Board.
    fn post_entry_deterministic(
        &self,
        worktree_root: &Path,
        entry: BoardEntry,
    ) -> Result<BoardDeterministicOutcome> {
        let _ = (worktree_root, entry);
        Err(GwtError::Other(
            "this Board provider cannot preserve a caller-supplied deterministic entry id; \
             refusing the append rather than risking a duplicate post or a false acknowledgement"
                .to_string(),
        ))
    }
    /// Load the hot projection snapshot.
    fn load_snapshot(&self, worktree_root: &Path) -> Result<CoordinationSnapshot>;
    /// Load the snapshot filtered to an audience scope.
    fn load_snapshot_for_scope(
        &self,
        worktree_root: &Path,
        scope: &BoardAudienceScope,
    ) -> Result<CoordinationSnapshot>;
    /// Load entries updated strictly after `since`.
    fn load_entries_since(
        &self,
        worktree_root: &Path,
        since: UtcTimestamp,
    ) -> Result<Vec<BoardEntry>>;
    /// Load entries updated strictly after `since`, filtered to a scope.
    fn load_entries_since_for_scope(
        &self,
        worktree_root: &Path,
        since: UtcTimestamp,
        scope: &BoardAudienceScope,
    ) -> Result<Vec<BoardEntry>>;
    /// Whether `author` posted a message of `kind` within `within`.
    fn has_recent_post_by(
        &self,
        worktree_root: &Path,
        author: &str,
        kind: &BoardEntryKind,
        within: time::Duration,
    ) -> Result<bool>;
    fn load_prompt_reminder(
        &self,
        worktree_root: &Path,
        diff_since: UtcTimestamp,
        scope: &BoardAudienceScope,
        status_author: &str,
        status_kind: &BoardEntryKind,
        status_since: UtcTimestamp,
    ) -> Result<PromptBoardRead> {
        let history_since = diff_since.min(status_since);
        let history = self.load_entries_since(worktree_root, history_since)?;
        Ok(PromptBoardRead::from_scoped_history(
            history,
            diff_since,
            scope,
            status_author,
            status_kind,
            status_since,
        ))
    }
    fn load_prompt_reminder_for_repo_hash(
        &self,
        worktree_root: &Path,
        _repo_hash: Option<&str>,
        request: PromptBoardReadRequest<'_>,
    ) -> Result<PromptBoardRead> {
        self.load_prompt_reminder(
            worktree_root,
            request.diff_since,
            request.scope,
            request.status_author,
            request.status_kind,
            request.status_since,
        )
    }
    /// Whether an entry with `entry_id` exists.
    fn board_entry_exists(&self, worktree_root: &Path, entry_id: &str) -> Result<bool>;
    /// Load a page of older entries before `before_entry_id`.
    fn load_entries_before(
        &self,
        worktree_root: &Path,
        before_entry_id: Option<&str>,
        limit: usize,
    ) -> Result<BoardHistoryPage>;
    /// Load a page of older entries before `before_entry_id`, filtered to a scope.
    fn load_entries_before_for_scope(
        &self,
        worktree_root: &Path,
        before_entry_id: Option<&str>,
        limit: usize,
        scope: &BoardAudienceScope,
    ) -> Result<BoardHistoryPage>;
    /// Refresh a scoped view after a Board change (Issue #4406). Providers
    /// without an append-only local history rebuild it every time.
    fn refresh_scoped_board_view(
        &self,
        worktree_root: &Path,
        scope: &BoardAudienceScope,
        _previous: Option<ScopedBoardView>,
    ) -> Result<(ScopedBoardView, ScopedBoardRefresh)> {
        let hot = self.load_snapshot(worktree_root)?.board;
        let board = self.load_snapshot_for_scope(worktree_root, scope)?.board;
        let view = ScopedBoardView::derived_from(scope, board, &hot);
        Ok((view, ScopedBoardRefresh::Rebuilt))
    }
}

/// Filesystem-backed Board provider (offline, default).
///
/// Delegates to the segmented JSONL event log + hot projection free functions,
/// so its behavior is identical to the pre-abstraction code path.
#[derive(Debug, Clone, Copy, Default)]
pub struct LocalProvider;

impl BoardProvider for LocalProvider {
    fn post_entry(&self, worktree_root: &Path, entry: BoardEntry) -> Result<CoordinationSnapshot> {
        post_entry(worktree_root, entry)
    }

    fn post_entry_outcome(
        &self,
        worktree_root: &Path,
        entry: BoardEntry,
    ) -> Result<BoardPostOutcome> {
        post_entry_outcome(worktree_root, entry)
    }

    fn recovery_capability(&self) -> BoardRecoveryCapability {
        BoardRecoveryCapability::ExactAcknowledgement
    }

    fn post_recovery_entry_exact(
        &self,
        worktree_root: &Path,
        entry: BoardEntry,
    ) -> BoardExactAppendResult<BoardExactAppendReceipt> {
        post_entry_exact(worktree_root, entry)
    }

    /// The event log stores whatever id the caller supplies and can look it up
    /// again, so the local Board honours deterministic identity (FR-069).
    fn supports_deterministic_identity(&self) -> bool {
        true
    }

    fn post_entry_deterministic(
        &self,
        worktree_root: &Path,
        entry: BoardEntry,
    ) -> Result<BoardDeterministicOutcome> {
        post_entry_deterministic(worktree_root, entry)
    }

    fn load_snapshot(&self, worktree_root: &Path) -> Result<CoordinationSnapshot> {
        load_snapshot(worktree_root)
    }

    fn refresh_scoped_board_view(
        &self,
        worktree_root: &Path,
        scope: &BoardAudienceScope,
        previous: Option<ScopedBoardView>,
    ) -> Result<(ScopedBoardView, ScopedBoardRefresh)> {
        refresh_scoped_board_view(worktree_root, scope, previous)
    }

    fn load_snapshot_for_scope(
        &self,
        worktree_root: &Path,
        scope: &BoardAudienceScope,
    ) -> Result<CoordinationSnapshot> {
        load_snapshot_for_scope(worktree_root, scope)
    }

    fn load_entries_since(
        &self,
        worktree_root: &Path,
        since: UtcTimestamp,
    ) -> Result<Vec<BoardEntry>> {
        load_entries_since(worktree_root, since)
    }

    fn load_entries_since_for_scope(
        &self,
        worktree_root: &Path,
        since: UtcTimestamp,
        scope: &BoardAudienceScope,
    ) -> Result<Vec<BoardEntry>> {
        load_entries_since_for_scope(worktree_root, since, scope)
    }

    fn has_recent_post_by(
        &self,
        worktree_root: &Path,
        author: &str,
        kind: &BoardEntryKind,
        within: time::Duration,
    ) -> Result<bool> {
        has_recent_post_by(worktree_root, author, kind, within)
    }

    fn load_prompt_reminder(
        &self,
        worktree_root: &Path,
        diff_since: UtcTimestamp,
        scope: &BoardAudienceScope,
        status_author: &str,
        status_kind: &BoardEntryKind,
        status_since: UtcTimestamp,
    ) -> Result<PromptBoardRead> {
        load_prompt_reminder(
            worktree_root,
            diff_since,
            scope,
            status_author,
            status_kind,
            status_since,
        )
    }

    fn load_prompt_reminder_for_repo_hash(
        &self,
        worktree_root: &Path,
        repo_hash: Option<&str>,
        request: PromptBoardReadRequest<'_>,
    ) -> Result<PromptBoardRead> {
        if crate::operation_deadline::current().is_some() {
            load_prompt_reminder_tail(worktree_root, repo_hash, request)
        } else {
            // SessionStart/Stop keep the existing initialization and legacy
            // migration contract. Only the deadline-bounded prompt is a tail.
            load_prompt_reminder_for_repo_hash(
                worktree_root,
                repo_hash,
                request.diff_since,
                request.scope,
                request.status_author,
                request.status_kind,
                request.status_since,
            )
        }
    }

    fn board_entry_exists(&self, worktree_root: &Path, entry_id: &str) -> Result<bool> {
        board_entry_exists(worktree_root, entry_id)
    }

    fn load_entries_before(
        &self,
        worktree_root: &Path,
        before_entry_id: Option<&str>,
        limit: usize,
    ) -> Result<BoardHistoryPage> {
        load_entries_before(worktree_root, before_entry_id, limit)
    }

    fn load_entries_before_for_scope(
        &self,
        worktree_root: &Path,
        before_entry_id: Option<&str>,
        limit: usize,
        scope: &BoardAudienceScope,
    ) -> Result<BoardHistoryPage> {
        load_entries_before_for_scope(worktree_root, before_entry_id, limit, scope)
    }
}

#[cfg(test)]
mod tests {
    use std::{path::Path, str::FromStr, sync::Arc, thread};

    use super::*;
    use crate::paths::gwt_project_dir_for_repo_path;
    use crate::test_support::ScopedGwtHome;

    #[test]
    fn discussion_index_survives_loss_and_the_hot_window() {
        let dir = tempfile::tempdir().unwrap();
        let draft = |kind, act| {
            let mut draft = BoardEntryDraft::new(AuthorKind::Agent, "a", kind, "body");
            draft.related_owners = vec!["8151".into()];
            draft.discussion = act;
            draft.finalize().unwrap()
        };
        let ask = draft(BoardEntryKind::Question, None);
        assert_eq!(ask.discussion, Some(BoardDiscussionAct::AskQuestion));
        post_entry(dir.path(), ask.clone()).unwrap();
        let open = load_discussion_store(dir.path()).unwrap();
        assert_eq!(open.open_questions().count(), 1);

        std::fs::remove_file(coordination_discussion_index_path(dir.path())).unwrap();
        assert_eq!(load_discussion_store(dir.path()).unwrap(), open);

        std::fs::write(coordination_discussion_index_path(dir.path()), "broken").unwrap();
        post_entry(
            dir.path(),
            draft(
                BoardEntryKind::Status,
                Some(BoardDiscussionAct::CloseQuestion {
                    question_id: ask.id.clone(),
                    ending: QuestionEnding::Withdrawn,
                    evidence: vec![],
                }),
            ),
        )
        .unwrap();
        let store = load_discussion_store(dir.path()).unwrap();
        assert!(store.question(&ask.id).unwrap().closing.is_some());
    }

    #[test]
    fn remote_import_appends_each_unknown_identity_once_and_keeps_the_local_text() {
        let dir = tempfile::tempdir().unwrap();
        let entry = |body: &str| {
            BoardEntry::new(
                AuthorKind::Agent,
                "a",
                BoardEntryKind::Decision,
                body,
                None,
                None,
                vec![],
                vec![],
            )
        };
        let own = entry("local text");
        post_entry(dir.path(), own.clone()).unwrap();
        let mut masked = own.clone();
        masked.body = "[REDACTED]".into();
        let remote = entry("from elsewhere");
        let batch = vec![masked, remote.clone(), remote.clone()];
        assert_eq!(
            import_remote_entries(dir.path(), batch.clone()).unwrap(),
            [remote.id.as_str()]
        );
        assert!(import_remote_entries(dir.path(), batch).unwrap().is_empty());
        let bodies: Vec<_> = load_snapshot(dir.path())
            .unwrap()
            .board
            .entries
            .into_iter()
            .map(|entry| entry.body)
            .collect();
        assert_eq!(bodies, ["local text", "from elsewhere"]);
    }

    #[test]
    fn discussion_sync_kind_allowlist_is_fixed() {
        for name in [
            "request", "status", "next", "claim", "impact", "question", "blocked", "handoff",
            "decision",
        ] {
            let kind = BoardEntryKind::from_str(name).unwrap();
            assert_eq!(
                kind.is_remote_shareable(),
                matches!(name, "blocked" | "handoff" | "decision")
            );
        }
    }

    /// Issue #3777: on Windows the atomic-replace retry slept a flat 25ms up to
    /// 20 times, so one contended `reminders` write could spend 500ms while
    /// UserPromptSubmit runs under a 200ms budget — it measured 111.8ms against
    /// 5-6ms for the sibling writes that have no retry loop. The schedule now
    /// starts small and never outlives the ambient deadline.
    #[test]
    fn replace_retry_schedule_starts_small_and_grows() {
        let delays = replace_retry_delays(Duration::from_millis(500)).collect::<Vec<_>>();
        assert_eq!(
            delays.first().copied(),
            // test-hygiene: allow-short-duration retry schedule arithmetic input; nothing waits on it
            Some(Duration::from_millis(1)),
            "the first retry must not cost more than the operation it retries"
        );
        // The final delay is truncated to whatever budget is left, so growth is
        // monotonic over every delay that was not cut short.
        let grown = &delays[..delays.len() - 1];
        assert!(
            grown.windows(2).all(|pair| pair[1] >= pair[0]),
            "delays must grow monotonically: {delays:?}"
        );
        assert!(
            delays.last().copied().unwrap_or_default() <= REPLACE_RETRY_MAX_DELAY,
            "the truncated final delay must still respect the cap: {delays:?}"
        );
        assert!(
            delays.iter().all(|delay| *delay <= REPLACE_RETRY_MAX_DELAY),
            "no single delay may exceed the cap: {delays:?}"
        );
        assert!(
            delays.iter().sum::<Duration>() <= Duration::from_millis(500),
            "the schedule must fit the budget it was given: {delays:?}"
        );
    }

    #[test]
    fn replace_retry_schedule_is_empty_without_budget() {
        assert_eq!(replace_retry_delays(Duration::ZERO).count(), 0);
    }

    #[test]
    fn replace_retry_schedule_fits_a_prompt_sized_budget() {
        // The UserPromptSubmit deadline leaves far less than 500ms by the time
        // the reminder sidecar is written; the schedule must not overrun it.
        // test-hygiene: allow-short-duration retry schedule arithmetic input; nothing waits on it
        let budget = Duration::from_millis(40);
        let delays = replace_retry_delays(budget).collect::<Vec<_>>();
        assert!(!delays.is_empty(), "a 40ms budget still allows retries");
        assert!(
            delays.iter().sum::<Duration>() <= budget,
            "schedule {delays:?} overran the {budget:?} budget"
        );
    }

    fn recovery_entry() -> BoardEntry {
        let mut entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "durable recovery update",
            Some("running".to_string()),
            Some("parent-entry".to_string()),
            vec!["recovery".to_string()],
            vec!["SPEC-1921".to_string()],
        )
        .with_title("Recovery delivery")
        .with_title_summary("Board recovery")
        .with_target_owner("session:session-1")
        .with_mention(BoardMention::new(
            BoardMentionTargetKind::Session,
            "session-1",
        ))
        .with_audience(vec!["workspace-1"])
        .with_origin_branch("work/issue-1974")
        .with_origin_session_id("session-1")
        .with_origin_agent_id("codex")
        .with_origin_worktree_form(BoardWorktreeForm::BranchBacked)
        .with_origin_recovery_id("recovery-1");
        entry.id = "recovery-entry-1".to_string();
        entry.created_at = "2026-08-09T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        entry.updated_at = entry.created_at;
        entry
    }

    fn persisted_segment_bytes(worktree_root: &Path) -> Vec<(String, Vec<u8>)> {
        let mut segments = std::fs::read_dir(coordination_events_segments_dir(worktree_root))
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name().to_str()?.to_string();
                (entry.path().extension().and_then(|value| value.to_str()) == Some("jsonl"))
                    .then(|| (name, std::fs::read(entry.path()).unwrap()))
            })
            .collect::<Vec<_>>();
        segments.sort_by(|left, right| left.0.cmp(&right.0));
        segments
    }

    #[test]
    fn committed_operation_result_wins_over_unlock_failure() {
        let result = arbitrate_coordination_lock_result(
            Ok("committed"),
            Err(std::io::Error::other("unlock failed")),
        );

        assert_eq!(
            result.expect("committed operation must remain successful"),
            "committed"
        );
    }

    #[test]
    fn operation_error_wins_when_unlock_also_fails() {
        let result: Result<()> = arbitrate_coordination_lock_result(
            Err(GwtError::Other("operation failed".to_string())),
            Err(std::io::Error::other("unlock failed")),
        );

        assert!(matches!(
            result,
            Err(GwtError::Other(message)) if message == "operation failed"
        ));
    }

    #[test]
    fn board_worktree_form_uses_canonical_wire_values() {
        for (form, wire) in [
            (BoardWorktreeForm::Ephemeral, "ephemeral"),
            (BoardWorktreeForm::BranchBacked, "branch-backed"),
            (BoardWorktreeForm::Unknown, "unknown"),
        ] {
            assert_eq!(serde_json::to_value(form).unwrap(), wire);
            assert_eq!(
                serde_json::from_value::<BoardWorktreeForm>(wire.into()).unwrap(),
                form
            );
        }
    }

    #[test]
    fn board_entry_recovery_origin_round_trips_and_legacy_defaults_to_none() {
        let entry = recovery_entry();

        let encoded = serde_json::to_value(&entry).unwrap();
        assert_eq!(encoded["origin_worktree_form"], "branch-backed");
        assert_eq!(encoded["origin_recovery_id"], "recovery-1");
        let decoded: BoardEntry = serde_json::from_value(encoded).unwrap();
        assert_eq!(
            decoded.origin_worktree_form,
            Some(BoardWorktreeForm::BranchBacked)
        );
        assert_eq!(decoded.origin_recovery_id.as_deref(), Some("recovery-1"));

        let legacy: BoardEntry = serde_json::from_value(serde_json::json!({
            "id": "legacy-entry",
            "author_kind": "agent",
            "author": "Codex",
            "kind": "status",
            "body": "legacy entry",
            "created_at": "2026-08-09T00:00:00Z",
            "updated_at": "2026-08-09T00:00:00Z"
        }))
        .unwrap();
        assert_eq!(legacy.origin_worktree_form, None);
        assert_eq!(legacy.origin_recovery_id, None);
    }

    #[test]
    fn board_payload_digest_is_versioned_semantic_and_normalizes_audience() {
        let entry = recovery_entry();
        let digest = board_entry_payload_digest(&entry).unwrap();
        assert!(digest.starts_with("v1:sha256:"));

        let mut generated_only = entry.clone();
        generated_only.id = "another-id".to_string();
        generated_only.created_at += time::Duration::hours(1);
        generated_only.updated_at += time::Duration::hours(2);
        generated_only.body_html = Some("<p>derived</p>".to_string());
        generated_only.audience = vec![" workspace-1 ".to_string(), "workspace-1".to_string()];
        assert_eq!(
            board_entry_payload_digest(&generated_only).unwrap(),
            digest,
            "identity, timestamps, derived HTML, and audience formatting are non-semantic"
        );

        let mut display_change = entry.clone();
        display_change.title = Some("Different title".to_string());
        assert_ne!(board_entry_payload_digest(&display_change).unwrap(), digest);

        let mut routing_change = entry.clone();
        routing_change.audience = vec!["workspace-2".to_string()];
        assert_ne!(board_entry_payload_digest(&routing_change).unwrap(), digest);

        let mut resolution_change = entry.clone();
        resolution_change.resolves_entry_ids = vec!["blocked-entry".to_string()];
        assert_ne!(
            board_entry_payload_digest(&resolution_change).unwrap(),
            digest
        );

        let mut origin_change = entry;
        origin_change.origin_worktree_form = Some(BoardWorktreeForm::Ephemeral);
        assert_ne!(board_entry_payload_digest(&origin_change).unwrap(), digest);
    }

    #[test]
    fn exact_post_appends_once_and_replays_same_semantic_payload() {
        let dir = tempfile::tempdir().unwrap();
        let entry = recovery_entry();

        let appended = post_entry_exact(dir.path(), entry.clone()).unwrap();
        assert_eq!(appended.entry_id, entry.id);
        assert_eq!(appended.disposition, BoardExactAppendDisposition::Appended);
        assert_eq!(
            appended.payload_digest,
            board_entry_payload_digest(&entry).unwrap()
        );
        assert_eq!(appended.refresh_error, None);

        let mut replay = entry.clone();
        replay.created_at += time::Duration::days(1);
        replay.updated_at += time::Duration::days(1);
        replay.body_html = Some("<p>not persisted</p>".to_string());
        replay.audience = vec![" workspace-1 ".to_string(), "workspace-1".to_string()];
        let replayed = post_entry_exact(dir.path(), replay).unwrap();
        assert_eq!(replayed.entry_id, entry.id);
        assert_eq!(replayed.disposition, BoardExactAppendDisposition::Replayed);
        assert_eq!(replayed.payload_digest, appended.payload_digest);
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 1);
        assert_eq!(load_snapshot(dir.path()).unwrap().board.entries.len(), 1);
    }

    #[test]
    fn exact_post_does_not_persist_derived_body_html() {
        let dir = tempfile::tempdir().unwrap();
        let mut entry = recovery_entry();
        entry.body_html = Some("<p>derived-recovery-html-must-not-persist</p>".to_string());

        post_entry_exact(dir.path(), entry).unwrap();

        let segment_bytes = std::fs::read_dir(coordination_events_segments_dir(dir.path()))
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter(|item| {
                item.path().extension().and_then(|value| value.to_str()) == Some("jsonl")
            })
            .map(|item| std::fs::read_to_string(item.path()).unwrap())
            .collect::<String>();
        let projection_bytes =
            std::fs::read_to_string(coordination_board_projection_path(dir.path())).unwrap();

        for persisted in [&segment_bytes, &projection_bytes] {
            assert!(!persisted.contains("derived-recovery-html-must-not-persist"));
            assert!(!persisted.contains("body_html"));
        }
    }

    #[test]
    fn normal_post_body_html_persistence_remains_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let mut entry = recovery_entry();
        entry.id = "normal-entry-with-derived-html".to_string();
        entry.body_html = Some("<p>normal-post-derived-html</p>".to_string());

        post_entry(dir.path(), entry).unwrap();

        let segments = persisted_segment_bytes(dir.path());
        let segment_bytes = segments
            .iter()
            .flat_map(|(_, bytes)| bytes.iter().copied())
            .collect::<Vec<_>>();
        let projection_bytes =
            std::fs::read(coordination_board_projection_path(dir.path())).unwrap();
        for persisted in [&segment_bytes, &projection_bytes] {
            let persisted = String::from_utf8_lossy(persisted);
            assert!(persisted.contains("normal-post-derived-html"));
            assert!(persisted.contains("body_html"));
        }
    }

    #[test]
    fn exact_post_rejects_same_id_with_different_payload() {
        let dir = tempfile::tempdir().unwrap();
        let entry = recovery_entry();
        post_entry_exact(dir.path(), entry.clone()).unwrap();

        let mut changed = entry.clone();
        changed.body = "mutated payload".to_string();
        let error = post_entry_exact(dir.path(), changed).unwrap_err();
        match error {
            BoardExactAppendError::Conflict(conflict) => {
                assert_eq!(conflict.entry_id, entry.id);
                assert_eq!(conflict.kind, BoardExactAppendConflictKind::PayloadMismatch);
                assert_eq!(conflict.existing_payload_digests.len(), 1);
                assert_ne!(
                    conflict.attempted_payload_digest,
                    conflict.existing_payload_digests[0]
                );
            }
            other => panic!("expected payload conflict, got {other}"),
        }
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 1);
    }

    #[test]
    fn exact_post_rejects_pre_existing_duplicate_identity_even_for_same_payload() {
        let dir = tempfile::tempdir().unwrap();
        ensure_repo_local_files(dir.path()).unwrap();
        let entry = recovery_entry();
        let event = CoordinationEvent::MessageAppended {
            entry: entry.clone(),
        };
        append_event_to_segments(dir.path(), &event, EVENT_SEGMENT_MAX_BYTES).unwrap();
        append_event_to_segments(dir.path(), &event, EVENT_SEGMENT_MAX_BYTES).unwrap();

        let error = post_entry_exact(dir.path(), entry.clone()).unwrap_err();
        match error {
            BoardExactAppendError::Conflict(conflict) => {
                assert_eq!(conflict.entry_id, entry.id);
                assert_eq!(
                    conflict.kind,
                    BoardExactAppendConflictKind::DuplicateIdentity
                );
                assert_eq!(conflict.existing_payload_digests.len(), 2);
                assert!(conflict
                    .existing_payload_digests
                    .iter()
                    .all(|digest| digest == &conflict.attempted_payload_digest));
            }
            other => panic!("expected duplicate identity conflict, got {other}"),
        }
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 2);
    }

    #[test]
    fn exact_post_preserves_segmented_and_late_legacy_same_id_for_duplicate_arbitration() {
        let dir = tempfile::tempdir().unwrap();
        ensure_repo_local_files(dir.path()).unwrap();
        let entry = recovery_entry();
        append_event_to_segments(
            dir.path(),
            &CoordinationEvent::MessageAppended {
                entry: entry.clone(),
            },
            EVENT_SEGMENT_MAX_BYTES,
        )
        .unwrap();
        load_snapshot(dir.path()).unwrap();
        write_events(
            &coordination_events_path(dir.path()),
            &[CoordinationEvent::MessageAppended {
                entry: entry.clone(),
            }],
        );

        let error = post_entry_exact(dir.path(), entry.clone()).unwrap_err();

        assert!(matches!(
            error,
            BoardExactAppendError::Conflict(BoardExactAppendConflict {
                kind: BoardExactAppendConflictKind::DuplicateIdentity,
                ..
            })
        ));
        assert!(!coordination_events_path(dir.path()).exists());
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 2);
    }

    #[test]
    fn exact_post_preserves_same_id_occurrences_within_late_legacy_log() {
        let dir = tempfile::tempdir().unwrap();
        ensure_repo_local_files(dir.path()).unwrap();
        let entry = recovery_entry();
        write_events(
            &coordination_events_path(dir.path()),
            &[
                CoordinationEvent::MessageAppended {
                    entry: entry.clone(),
                },
                CoordinationEvent::MessageAppended {
                    entry: entry.clone(),
                },
            ],
        );

        let error = post_entry_exact(dir.path(), entry).unwrap_err();

        assert!(matches!(
            error,
            BoardExactAppendError::Conflict(BoardExactAppendConflict {
                kind: BoardExactAppendConflictKind::DuplicateIdentity,
                ..
            })
        ));
        assert!(!coordination_events_path(dir.path()).exists());
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 2);
    }

    #[test]
    fn exact_post_does_not_duplicate_fsynced_late_legacy_import_on_retry() {
        let dir = tempfile::tempdir().unwrap();
        load_snapshot(dir.path()).unwrap();
        let entry = recovery_entry();
        write_events(
            &coordination_events_path(dir.path()),
            &[CoordinationEvent::MessageAppended {
                entry: entry.clone(),
            }],
        );
        fail_next_event_manifest_write();

        let first = post_entry_exact(dir.path(), entry.clone())
            .expect("fsynced legacy import must not surface as retryable storage failure");

        assert_eq!(first.disposition, BoardExactAppendDisposition::Replayed);
        assert!(!coordination_events_path(dir.path()).exists());
        let second = post_entry_exact(dir.path(), entry).unwrap();
        assert_eq!(second.disposition, BoardExactAppendDisposition::Replayed);
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 1);
    }

    #[test]
    fn exact_post_replays_after_legacy_segment_publish_before_cleanup_failure() {
        let dir = tempfile::tempdir().unwrap();
        load_snapshot(dir.path()).unwrap();
        let entry = recovery_entry();
        write_events(
            &coordination_events_path(dir.path()),
            &[CoordinationEvent::MessageAppended {
                entry: entry.clone(),
            }],
        );
        fail_next_exact_legacy_cleanup();

        let first_error = post_entry_exact(dir.path(), entry.clone()).unwrap_err();
        assert!(matches!(first_error, BoardExactAppendError::Storage(_)));
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 1);

        let replayed = post_entry_exact(dir.path(), entry).unwrap();

        assert_eq!(replayed.disposition, BoardExactAppendDisposition::Replayed);
        assert!(!coordination_events_path(dir.path()).exists());
        assert!(!exact_legacy_import_inflight_path(&coordination_dir(dir.path())).exists());
        assert!(!exact_legacy_import_journal_path(&coordination_dir(dir.path())).exists());
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 1);
        assert_eq!(load_snapshot(dir.path()).unwrap().board.total_entries, 1);
    }

    #[test]
    fn exact_post_retries_target_directory_sync_before_source_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        load_snapshot(dir.path()).unwrap();
        let entry = recovery_entry();
        write_events(
            &coordination_events_path(dir.path()),
            &[CoordinationEvent::MessageAppended {
                entry: entry.clone(),
            }],
        );
        fail_exact_legacy_target_dir_syncs(2);

        let first_error = post_entry_exact(dir.path(), entry.clone()).unwrap_err();
        assert!(matches!(first_error, BoardExactAppendError::Storage(_)));

        let retry_error = post_entry_exact(dir.path(), entry.clone()).unwrap_err();
        assert!(matches!(retry_error, BoardExactAppendError::Storage(_)));
        let coordination_root = coordination_dir(dir.path());
        assert!(exact_legacy_import_inflight_path(&coordination_root).exists());
        assert!(exact_legacy_import_journal_path(&coordination_root).exists());

        let replayed = post_entry_exact(dir.path(), entry).unwrap();

        assert_eq!(replayed.disposition, BoardExactAppendDisposition::Replayed);
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 1);
    }

    #[test]
    fn exact_post_seals_import_target_before_journal_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        load_snapshot(dir.path()).unwrap();
        let recovery = recovery_entry();
        let legacy_path = coordination_events_path(dir.path());
        write_events(
            &legacy_path,
            &[CoordinationEvent::MessageAppended {
                entry: recovery.clone(),
            }],
        );
        let source_bytes = std::fs::read(&legacy_path).unwrap();
        fail_next_exact_legacy_journal_cleanup_dir_sync();

        let first_error = post_entry_exact(dir.path(), recovery.clone()).unwrap_err();

        assert!(matches!(first_error, BoardExactAppendError::Storage(_)));
        let coordination_root = coordination_dir(dir.path());
        assert!(!exact_legacy_import_inflight_path(&coordination_root).exists());
        assert!(!exact_legacy_import_journal_path(&coordination_root).exists());
        let (target_file, target_bytes) = persisted_segment_bytes(dir.path())
            .into_iter()
            .find(|(_, bytes)| !bytes.is_empty())
            .expect("published exact import target");

        let mut normal = recovery_entry();
        normal.id = "normal-after-journal-cleanup-response-loss".to_string();
        normal.body = "normal append must use the sealed successor".to_string();
        post_entry(dir.path(), normal).unwrap();

        let restored_journal = ExactLegacyImportJournal {
            version: EXACT_LEGACY_IMPORT_JOURNAL_VERSION,
            source_digest: exact_import_digest(&source_bytes),
            target_digest: exact_import_digest(&target_bytes),
            target_file: target_file.clone(),
            entries: 1,
        };
        write_atomic_json(
            &exact_legacy_import_journal_path(&coordination_root),
            &restored_journal,
        )
        .unwrap();
        sync_coordination_directory(&coordination_root).unwrap();

        let replayed = post_entry_exact(dir.path(), recovery).unwrap();

        assert_eq!(replayed.disposition, BoardExactAppendDisposition::Replayed);
        assert_eq!(
            std::fs::read(coordination_events_segments_dir(dir.path()).join(&target_file)).unwrap(),
            target_bytes
        );
        let manifest = load_event_manifest(dir.path()).unwrap();
        assert_ne!(manifest.active_segment, target_file);
        assert_eq!(manifest.total_entries(), 2);
    }

    #[test]
    fn exact_post_resumes_legacy_inflight_before_journal_publish() {
        let dir = tempfile::tempdir().unwrap();
        load_snapshot(dir.path()).unwrap();
        let entry = recovery_entry();
        let coordination_root = coordination_dir(dir.path());
        let legacy_path = coordination_events_path(dir.path());
        let inflight_path = exact_legacy_import_inflight_path(&coordination_root);
        write_events(
            &legacy_path,
            &[CoordinationEvent::MessageAppended {
                entry: entry.clone(),
            }],
        );
        std::fs::rename(&legacy_path, &inflight_path).unwrap();
        sync_coordination_directory(&coordination_root).unwrap();

        let replayed = post_entry_exact(dir.path(), entry).unwrap();

        assert_eq!(replayed.disposition, BoardExactAppendDisposition::Replayed);
        assert!(!inflight_path.exists());
        assert!(!exact_legacy_import_journal_path(&coordination_root).exists());
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 1);
    }

    #[test]
    fn exact_post_finishes_published_import_after_inflight_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        load_snapshot(dir.path()).unwrap();
        let entry = recovery_entry();
        let coordination_root = coordination_dir(dir.path());
        let legacy_path = coordination_events_path(dir.path());
        let inflight_path = exact_legacy_import_inflight_path(&coordination_root);
        let journal_path = exact_legacy_import_journal_path(&coordination_root);
        write_events(
            &legacy_path,
            &[CoordinationEvent::MessageAppended {
                entry: entry.clone(),
            }],
        );
        std::fs::rename(&legacy_path, &inflight_path).unwrap();
        sync_coordination_directory(&coordination_root).unwrap();
        let journal =
            prepare_exact_legacy_import_journal(&coordination_root, &inflight_path, &journal_path)
                .unwrap();
        let target_bytes = exact_legacy_import_target_bytes(&inflight_path, &journal).unwrap();
        let segments_dir = coordination_events_segments_dir_from_root(&coordination_root);
        publish_exact_legacy_import_target(
            &segments_dir,
            &segments_dir.join(&journal.target_file),
            &target_bytes,
        )
        .unwrap();
        std::fs::remove_file(&inflight_path).unwrap();
        sync_coordination_directory(&coordination_root).unwrap();

        let replayed = post_entry_exact(dir.path(), entry).unwrap();

        assert_eq!(replayed.disposition, BoardExactAppendDisposition::Replayed);
        assert!(!journal_path.exists());
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 1);
    }

    #[test]
    fn normal_post_fails_closed_before_exact_target_publish() {
        let dir = tempfile::tempdir().unwrap();
        load_snapshot(dir.path()).unwrap();
        let recovery = recovery_entry();
        write_events(
            &coordination_events_path(dir.path()),
            &[CoordinationEvent::MessageAppended {
                entry: recovery.clone(),
            }],
        );
        fail_next_exact_legacy_target_publish();
        post_entry_exact(dir.path(), recovery.clone()).unwrap_err();

        let mut normal = recovery_entry();
        normal.id = "normal-before-exact-target-publish".to_string();
        normal.body = "normal append while exact target is pending".to_string();
        let coordination_root = coordination_dir(dir.path());
        let inflight_path = exact_legacy_import_inflight_path(&coordination_root);
        let journal_path = exact_legacy_import_journal_path(&coordination_root);
        let segments_before = persisted_segment_bytes(dir.path());
        let manifest_before = std::fs::read(coordination_events_manifest_path(dir.path())).unwrap();
        let inflight_before = std::fs::read(&inflight_path).unwrap();
        let journal_before = std::fs::read(&journal_path).unwrap();

        let error = post_entry(dir.path(), normal.clone()).unwrap_err();

        assert!(error
            .to_string()
            .contains("exact Board legacy import recovery"));
        assert_eq!(persisted_segment_bytes(dir.path()), segments_before);
        assert_eq!(
            std::fs::read(coordination_events_manifest_path(dir.path())).unwrap(),
            manifest_before
        );
        assert_eq!(std::fs::read(&inflight_path).unwrap(), inflight_before);
        assert_eq!(std::fs::read(&journal_path).unwrap(), journal_before);

        let replayed = post_entry_exact(dir.path(), recovery).unwrap();
        let snapshot = post_entry(dir.path(), normal).unwrap();

        assert_eq!(replayed.disposition, BoardExactAppendDisposition::Replayed);
        assert_eq!(snapshot.board.total_entries, 2);
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 2);
    }

    #[test]
    fn normal_post_fails_closed_after_exact_target_publish_before_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        load_snapshot(dir.path()).unwrap();
        let recovery = recovery_entry();
        write_events(
            &coordination_events_path(dir.path()),
            &[CoordinationEvent::MessageAppended {
                entry: recovery.clone(),
            }],
        );
        fail_next_exact_legacy_cleanup();
        post_entry_exact(dir.path(), recovery.clone()).unwrap_err();

        let mut normal = recovery_entry();
        normal.id = "normal-after-exact-target-publish".to_string();
        normal.body = "normal append while exact cleanup is pending".to_string();
        let coordination_root = coordination_dir(dir.path());
        let inflight_path = exact_legacy_import_inflight_path(&coordination_root);
        let journal_path = exact_legacy_import_journal_path(&coordination_root);
        let segments_before = persisted_segment_bytes(dir.path());
        let manifest_before = std::fs::read(coordination_events_manifest_path(dir.path())).unwrap();
        let inflight_before = std::fs::read(&inflight_path).unwrap();
        let journal_before = std::fs::read(&journal_path).unwrap();

        let error = post_entry(dir.path(), normal.clone()).unwrap_err();

        assert!(error
            .to_string()
            .contains("exact Board legacy import recovery"));
        assert_eq!(persisted_segment_bytes(dir.path()), segments_before);
        assert_eq!(
            std::fs::read(coordination_events_manifest_path(dir.path())).unwrap(),
            manifest_before
        );
        assert_eq!(std::fs::read(&inflight_path).unwrap(), inflight_before);
        assert_eq!(std::fs::read(&journal_path).unwrap(), journal_before);

        let replayed = post_entry_exact(dir.path(), recovery).unwrap();
        let snapshot = post_entry(dir.path(), normal).unwrap();

        assert_eq!(replayed.disposition, BoardExactAppendDisposition::Replayed);
        assert_eq!(snapshot.board.total_entries, 2);
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 2);
    }

    #[test]
    fn normal_post_still_deduplicates_late_legacy_identity() {
        let dir = tempfile::tempdir().unwrap();
        let entry = recovery_entry();
        post_entry(dir.path(), entry.clone()).unwrap();
        write_events(
            &coordination_events_path(dir.path()),
            &[CoordinationEvent::MessageAppended { entry }],
        );
        let mut next = recovery_entry();
        next.id = "normal-post-after-legacy-duplicate".to_string();
        next.body = "normal post remains legacy compatible".to_string();

        let snapshot = post_entry(dir.path(), next).unwrap();

        assert!(!coordination_events_path(dir.path()).exists());
        assert_eq!(snapshot.board.total_entries, 2);
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 2);
    }

    #[test]
    fn exact_post_imports_late_legacy_identity_before_replay_decision() {
        let dir = tempfile::tempdir().unwrap();
        load_snapshot(dir.path()).unwrap();
        let entry = recovery_entry();
        write_events(
            &coordination_events_path(dir.path()),
            &[CoordinationEvent::MessageAppended {
                entry: entry.clone(),
            }],
        );

        let receipt = post_entry_exact(dir.path(), entry.clone()).unwrap();

        assert_eq!(receipt.disposition, BoardExactAppendDisposition::Replayed);
        assert!(!coordination_events_path(dir.path()).exists());
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 1);
        let snapshot = load_snapshot(dir.path()).unwrap();
        assert_eq!(snapshot.board.entries.len(), 1);
        assert_eq!(snapshot.board.entries[0].id, entry.id);
    }

    #[test]
    fn exact_post_uses_durable_bulk_import_for_legacy_only_storage() {
        let dir = tempfile::tempdir().unwrap();
        let entry = recovery_entry();
        write_events(
            &coordination_events_path(dir.path()),
            &[CoordinationEvent::MessageAppended {
                entry: entry.clone(),
            }],
        );
        fail_next_exact_legacy_target_publish();

        let first_error = post_entry_exact(dir.path(), entry.clone()).unwrap_err();

        assert!(matches!(first_error, BoardExactAppendError::Storage(_)));
        let coordination_root = coordination_dir(dir.path());
        assert!(exact_legacy_import_inflight_path(&coordination_root).exists());
        assert!(exact_legacy_import_journal_path(&coordination_root).exists());
        let replayed = post_entry_exact(dir.path(), entry).unwrap();
        assert_eq!(replayed.disposition, BoardExactAppendDisposition::Replayed);
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 1);
    }

    #[test]
    fn exact_post_rejects_journal_target_unrelated_to_present_source() {
        let dir = tempfile::tempdir().unwrap();
        let mut existing = recovery_entry();
        existing.id = "pre-existing-segment-entry".to_string();
        existing.body = "pre-existing segment payload".to_string();
        post_entry(dir.path(), existing).unwrap();

        let coordination_root = coordination_dir(dir.path());
        let legacy_path = coordination_events_path(dir.path());
        let inflight_path = exact_legacy_import_inflight_path(&coordination_root);
        let journal_path = exact_legacy_import_journal_path(&coordination_root);
        let mut legacy = recovery_entry();
        legacy.id = "legacy-source-entry".to_string();
        legacy.body = "legacy source payload must not be lost".to_string();
        write_events(
            &legacy_path,
            &[CoordinationEvent::MessageAppended { entry: legacy }],
        );
        std::fs::rename(&legacy_path, &inflight_path).unwrap();
        sync_coordination_directory(&coordination_root).unwrap();

        let manifest = load_event_manifest(dir.path()).unwrap();
        let target_file = manifest.active_segment;
        let target_path = coordination_events_segments_dir(dir.path()).join(&target_file);
        let target_bytes = std::fs::read(&target_path).unwrap();
        let source_bytes = std::fs::read(&inflight_path).unwrap();
        let forged = ExactLegacyImportJournal {
            version: EXACT_LEGACY_IMPORT_JOURNAL_VERSION,
            source_digest: exact_import_digest(&source_bytes),
            target_digest: exact_import_digest(&target_bytes),
            target_file,
            entries: 1,
        };
        write_atomic_json(&journal_path, &forged).unwrap();
        sync_coordination_directory(&coordination_root).unwrap();
        let segments_before = persisted_segment_bytes(dir.path());
        let mut attempted = recovery_entry();
        attempted.id = "new-exact-attempt".to_string();

        let error = post_entry_exact(dir.path(), attempted).unwrap_err();

        assert!(matches!(error, BoardExactAppendError::Storage(_)));
        assert!(inflight_path.exists());
        assert!(journal_path.exists());
        assert_eq!(persisted_segment_bytes(dir.path()), segments_before);
    }

    #[test]
    fn exact_post_repairs_unrelated_late_legacy_projection_before_new_append() {
        let dir = tempfile::tempdir().unwrap();
        load_snapshot(dir.path()).unwrap();
        let mut legacy = recovery_entry();
        legacy.id = "unrelated-legacy-entry".to_string();
        legacy.body = "unrelated late legacy payload".to_string();
        write_events(
            &coordination_events_path(dir.path()),
            &[CoordinationEvent::MessageAppended {
                entry: legacy.clone(),
            }],
        );
        let entry = recovery_entry();

        let receipt = post_entry_exact(dir.path(), entry.clone()).unwrap();

        assert_eq!(receipt.disposition, BoardExactAppendDisposition::Appended);
        assert!(!coordination_events_path(dir.path()).exists());
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 2);
        let snapshot = load_snapshot(dir.path()).unwrap();
        assert_eq!(snapshot.board.total_entries, 2);
        assert_eq!(
            snapshot
                .board
                .entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            vec![legacy.id.as_str(), entry.id.as_str()]
        );
    }

    #[test]
    fn exact_post_repairs_late_legacy_projection_before_conflict_decision() {
        let dir = tempfile::tempdir().unwrap();
        ensure_repo_local_files(dir.path()).unwrap();
        let existing = recovery_entry();
        append_event_to_segments(
            dir.path(),
            &CoordinationEvent::MessageAppended {
                entry: existing.clone(),
            },
            EVENT_SEGMENT_MAX_BYTES,
        )
        .unwrap();
        load_snapshot(dir.path()).unwrap();

        let mut legacy = recovery_entry();
        legacy.id = "unrelated-late-legacy-conflict".to_string();
        legacy.body = "late legacy payload before conflict".to_string();
        write_events(
            &coordination_events_path(dir.path()),
            &[CoordinationEvent::MessageAppended {
                entry: legacy.clone(),
            }],
        );
        let mut attempted = existing.clone();
        attempted.body = "different payload".to_string();

        let error = post_entry_exact(dir.path(), attempted).unwrap_err();

        assert!(matches!(
            error,
            BoardExactAppendError::Conflict(BoardExactAppendConflict {
                kind: BoardExactAppendConflictKind::PayloadMismatch,
                ..
            })
        ));
        let repaired_projection: BoardProjection =
            load_json_or_default(&coordination_board_projection_path(dir.path())).unwrap();
        assert_eq!(repaired_projection.total_entries, 2);
        assert_eq!(
            repaired_projection
                .entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            vec![existing.id.as_str(), legacy.id.as_str()]
        );
    }

    #[test]
    fn exact_post_scans_identity_across_all_event_segments() {
        let dir = tempfile::tempdir().unwrap();
        ensure_repo_local_files(dir.path()).unwrap();
        let entry = recovery_entry();
        append_event_to_segments(
            dir.path(),
            &CoordinationEvent::MessageAppended {
                entry: entry.clone(),
            },
            128,
        )
        .unwrap();
        for idx in 0..3 {
            let mut filler = recovery_entry();
            filler.id = format!("filler-{idx}");
            filler.body = format!("filler-{idx}-{}", "x".repeat(256));
            append_event_to_segments(
                dir.path(),
                &CoordinationEvent::MessageAppended { entry: filler },
                128,
            )
            .unwrap();
        }
        assert!(load_event_manifest(dir.path()).unwrap().segments.len() > 1);

        let receipt = post_entry_exact(dir.path(), entry).unwrap();

        assert_eq!(receipt.disposition, BoardExactAppendDisposition::Replayed);
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 4);
    }

    #[test]
    fn concurrent_exact_retries_append_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = Arc::new(dir.path().to_path_buf());
        let entry = Arc::new(recovery_entry());
        let mut handles = Vec::new();
        for _ in 0..8 {
            let root = Arc::clone(&root);
            let entry = Arc::clone(&entry);
            handles.push(thread::spawn(move || {
                post_entry_exact(root.as_path(), (*entry).clone()).unwrap()
            }));
        }

        let receipts = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            receipts
                .iter()
                .filter(|receipt| { receipt.disposition == BoardExactAppendDisposition::Appended })
                .count(),
            1
        );
        assert_eq!(
            receipts
                .iter()
                .filter(|receipt| { receipt.disposition == BoardExactAppendDisposition::Replayed })
                .count(),
            7
        );
        assert_eq!(
            load_event_manifest(root.as_path()).unwrap().total_entries(),
            1
        );
    }

    #[test]
    fn local_provider_matches_free_functions() {
        // SPEC-2959 FR-002/FR-003: LocalProvider must behave identically to the
        // filesystem free functions it delegates to.
        let provider = LocalProvider;
        let dir = tempfile::tempdir().unwrap();

        let parent = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "root",
            None,
            None,
            vec![],
            vec![],
        );
        let parent_id = parent.id.clone();

        // post_entry via provider, then verify via both provider and free fn.
        let posted = provider.post_entry(dir.path(), parent).unwrap();
        assert_eq!(posted.board.entries.len(), 1);

        let via_provider = provider.load_snapshot(dir.path()).unwrap();
        let via_free = load_snapshot(dir.path()).unwrap();
        assert_eq!(via_provider.board.entries, via_free.board.entries);

        assert_eq!(
            provider.board_entry_exists(dir.path(), &parent_id).unwrap(),
            board_entry_exists(dir.path(), &parent_id).unwrap(),
        );
        assert!(provider.board_entry_exists(dir.path(), &parent_id).unwrap());
        assert!(!provider.board_entry_exists(dir.path(), "missing").unwrap());

        let reply = BoardEntry::new(
            AuthorKind::User,
            "You",
            BoardEntryKind::Status,
            "reply",
            None,
            Some(parent_id.clone()),
            vec![],
            vec![],
        );
        provider.post_entry(dir.path(), reply).unwrap();

        let since = UtcTimestamp::UNIX_EPOCH;
        assert_eq!(
            provider.load_entries_since(dir.path(), since).unwrap(),
            load_entries_since(dir.path(), since).unwrap(),
        );

        let page_provider = provider.load_entries_before(dir.path(), None, 10).unwrap();
        let page_free = load_entries_before(dir.path(), None, 10).unwrap();
        assert_eq!(page_provider.entries, page_free.entries);
        assert_eq!(page_provider.has_more_before, page_free.has_more_before);

        assert_eq!(
            provider
                .has_recent_post_by(
                    dir.path(),
                    "You",
                    &BoardEntryKind::Status,
                    time::Duration::hours(1)
                )
                .unwrap(),
            has_recent_post_by(
                dir.path(),
                "You",
                &BoardEntryKind::Status,
                time::Duration::hours(1)
            )
            .unwrap(),
        );
    }

    #[test]
    fn local_provider_advertises_and_delegates_exact_recovery_append() {
        let provider = LocalProvider;
        let dir = tempfile::tempdir().unwrap();
        let entry = recovery_entry();

        assert_eq!(
            provider.recovery_capability(),
            BoardRecoveryCapability::ExactAcknowledgement
        );
        let appended = provider
            .post_recovery_entry_exact(dir.path(), entry.clone())
            .unwrap();
        let replayed = provider
            .post_recovery_entry_exact(dir.path(), entry)
            .unwrap();

        assert_eq!(appended.disposition, BoardExactAppendDisposition::Appended);
        assert_eq!(replayed.disposition, BoardExactAppendDisposition::Replayed);
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 1);
    }

    #[test]
    fn post_entry_outcome_reports_commit_when_projection_refresh_fails() {
        let dir = tempfile::tempdir().unwrap();
        load_snapshot(dir.path()).unwrap();

        let projection_path = coordination_board_projection_path(dir.path());
        std::fs::remove_file(&projection_path).unwrap();
        std::fs::create_dir(&projection_path).unwrap();

        let entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "committed entry",
            None,
            None,
            vec![],
            vec![],
        );
        let entry_id = entry.id.clone();

        let outcome = post_entry_outcome(dir.path(), entry).unwrap();
        match outcome {
            BoardPostOutcome::CommittedWithoutSnapshot {
                entry_id: committed_id,
                refresh_error,
            } => {
                assert_eq!(committed_id, entry_id);
                assert!(!refresh_error.is_empty());
            }
            BoardPostOutcome::Refreshed(_) => {
                panic!("projection refresh failure must preserve the commit outcome")
            }
        }

        std::fs::remove_dir(&projection_path).unwrap();
        let repaired = load_snapshot(dir.path()).unwrap();
        assert_eq!(repaired.board.entries.len(), 1);
        assert_eq!(repaired.board.entries[0].id, entry_id);
    }

    #[test]
    fn post_entry_outcome_reports_commit_when_manifest_write_fails_after_event_fsync() {
        let dir = tempfile::tempdir().unwrap();
        load_snapshot(dir.path()).unwrap();
        let entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "manifest boundary entry",
            None,
            None,
            vec![],
            vec![],
        );
        let entry_id = entry.id.clone();
        fail_next_event_manifest_write();

        let outcome = post_entry_outcome(dir.path(), entry)
            .expect("fsynced event must be reported as committed");

        assert!(matches!(
            outcome,
            BoardPostOutcome::CommittedWithoutSnapshot {
                entry_id: committed_id,
                ..
            } if committed_id == entry_id
        ));
        let repaired = load_snapshot(dir.path()).expect("repair manifest from segments");
        assert_eq!(repaired.board.entries.len(), 1);
        assert_eq!(repaired.board.entries[0].id, entry_id);
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 1);
    }

    #[test]
    fn exact_post_receipt_preserves_commit_when_manifest_refresh_fails_after_event_fsync() {
        let dir = tempfile::tempdir().unwrap();
        load_snapshot(dir.path()).unwrap();
        let entry = recovery_entry();
        fail_next_event_manifest_write();

        let appended = post_entry_exact(dir.path(), entry.clone())
            .expect("fsynced exact event must return a committed receipt");

        assert_eq!(appended.disposition, BoardExactAppendDisposition::Appended);
        assert!(appended
            .refresh_error
            .as_deref()
            .is_some_and(|error| error.contains("manifest")));
        let stale_manifest: EventSegmentManifest = serde_json::from_str(
            &std::fs::read_to_string(coordination_events_manifest_path(dir.path())).unwrap(),
        )
        .unwrap();
        assert_eq!(stale_manifest.total_entries(), 0);

        let replayed = post_entry_exact(dir.path(), entry).unwrap();
        assert_eq!(replayed.disposition, BoardExactAppendDisposition::Replayed);
        let persisted_manifest: EventSegmentManifest = serde_json::from_str(
            &std::fs::read_to_string(coordination_events_manifest_path(dir.path())).unwrap(),
        )
        .unwrap();
        assert_eq!(persisted_manifest.total_entries(), 1);
        assert_eq!(persisted_manifest.segments.len(), 1);
        assert_eq!(persisted_manifest.segments[0].entries, 1);
        assert_eq!(
            persisted_manifest.segments[0].bytes,
            coordination_events_segments_dir(dir.path())
                .join(&persisted_manifest.segments[0].file)
                .metadata()
                .unwrap()
                .len()
        );
        let repaired_projection: BoardProjection =
            load_json_or_default(&coordination_board_projection_path(dir.path())).unwrap();
        assert_eq!(repaired_projection.entries.len(), 1);
        assert_eq!(repaired_projection.total_entries, 1);
    }

    #[test]
    fn exact_post_receipt_preserves_commit_when_projection_refresh_fails() {
        let dir = tempfile::tempdir().unwrap();
        load_snapshot(dir.path()).unwrap();
        let projection_path = coordination_board_projection_path(dir.path());
        std::fs::remove_file(&projection_path).unwrap();
        std::fs::create_dir(&projection_path).unwrap();
        let entry = recovery_entry();

        let appended = post_entry_exact(dir.path(), entry.clone())
            .expect("projection refresh failure must not hide the committed append");

        assert_eq!(appended.disposition, BoardExactAppendDisposition::Appended);
        assert!(appended.refresh_error.is_some());
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 1);

        let replayed_while_blocked = post_entry_exact(dir.path(), entry.clone()).unwrap();
        assert_eq!(
            replayed_while_blocked.disposition,
            BoardExactAppendDisposition::Replayed
        );
        assert!(replayed_while_blocked.refresh_error.is_some());

        std::fs::remove_dir(&projection_path).unwrap();

        let replayed = post_entry_exact(dir.path(), entry.clone()).unwrap();
        assert_eq!(replayed.disposition, BoardExactAppendDisposition::Replayed);
        assert!(replayed.refresh_error.is_none());
        let repaired_projection: BoardProjection = load_json_or_default(&projection_path).unwrap();
        assert_eq!(repaired_projection.entries.len(), 1);
        assert_eq!(repaired_projection.entries[0].id, entry.id);
    }

    #[test]
    fn load_snapshot_bootstraps_empty_files() {
        let dir = tempfile::tempdir().unwrap();

        let snapshot = load_snapshot(dir.path()).unwrap();

        assert!(snapshot.board.entries.is_empty());
        assert!(coordination_events_manifest_path(dir.path()).exists());
        assert!(coordination_events_segments_dir(dir.path()).is_dir());
        assert!(coordination_board_projection_path(dir.path()).exists());
        assert!(!coordination_dir(dir.path())
            .join("cards.latest.json")
            .exists());
    }

    #[test]
    fn board_entry_mentions_default_empty_and_legacy_compatible() {
        let legacy = serde_json::json!({
            "id": "entry-1",
            "author_kind": "agent",
            "author": "Codex",
            "kind": "status",
            "body": "legacy entry",
            "created_at": "2026-05-07T00:00:00Z",
            "updated_at": "2026-05-07T00:00:00Z"
        });

        let entry: BoardEntry = serde_json::from_value(legacy).unwrap();

        assert!(entry.mentions.is_empty());
    }

    #[test]
    fn board_entry_with_title_sets_trims_and_ignores_empty() {
        let base = BoardEntry::new(
            AuthorKind::User,
            "You",
            BoardEntryKind::Status,
            "body",
            None,
            None,
            vec![],
            vec![],
        );
        assert_eq!(base.title, None, "default title is None");
        assert_eq!(
            base.clone()
                .with_title("  Release notes  ")
                .title
                .as_deref(),
            Some("  Release notes  "),
            "title is set (whitespace preserved on the inside)"
        );
        assert_eq!(
            base.clone().with_title("   ").title,
            None,
            "all-whitespace title is ignored"
        );
    }

    #[test]
    fn board_entry_title_and_body_html_are_backward_compatible() {
        // Legacy JSON without `title` / `body_html` deserializes with None.
        let legacy = serde_json::json!({
            "id": "entry-1",
            "author_kind": "agent",
            "author": "Codex",
            "kind": "status",
            "body": "legacy entry",
            "created_at": "2026-05-07T00:00:00Z",
            "updated_at": "2026-05-07T00:00:00Z"
        });
        let entry: BoardEntry = serde_json::from_value(legacy).unwrap();
        assert_eq!(entry.title, None);
        assert_eq!(entry.body_html, None);

        // `body_html` is serialize-only: never written when None, and never
        // read back from inbound JSON (skip_deserializing keeps it None).
        let mut e = BoardEntry::new(
            AuthorKind::User,
            "You",
            BoardEntryKind::Status,
            "b",
            None,
            None,
            vec![],
            vec![],
        );
        let no_html = serde_json::to_value(&e).unwrap();
        assert!(no_html.get("body_html").is_none(), "None body_html omitted");
        e.body_html = Some("<p>x</p>".to_string());
        let with_html = serde_json::to_value(&e).unwrap();
        assert_eq!(
            with_html["body_html"], "<p>x</p>",
            "Some body_html serializes"
        );
        let round: BoardEntry = serde_json::from_value(with_html).unwrap();
        assert_eq!(round.body_html, None, "body_html never deserialized back");
    }

    #[test]
    fn board_entry_audience_round_trips_and_legacy_absence_is_broadcast() {
        let legacy = serde_json::json!({
            "id": "entry-1",
            "author_kind": "agent",
            "author": "Codex",
            "kind": "status",
            "body": "legacy entry",
            "created_at": "2026-05-07T00:00:00Z",
            "updated_at": "2026-05-07T00:00:00Z"
        });

        let legacy_entry: BoardEntry = serde_json::from_value(legacy).unwrap();
        assert!(legacy_entry.audience.is_empty());
        assert!(board_entry_visible_for_scope(
            &legacy_entry,
            &BoardAudienceScope::Workspace("workspace-a".to_string())
        ));
        assert!(board_entry_visible_for_scope(
            &legacy_entry,
            &BoardAudienceScope::Broadcast
        ));

        let entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Question,
            "Can workspace-a see this?",
            None,
            None,
            vec![],
            vec![],
        )
        .with_audience(vec![" workspace-a ", "workspace-a", "workspace-b"]);

        let encoded = serde_json::to_value(&entry).unwrap();
        assert_eq!(encoded["audience"][0], "workspace-a");
        assert_eq!(encoded["audience"][1], "workspace-b");

        let decoded: BoardEntry = serde_json::from_value(encoded).unwrap();
        assert_eq!(
            decoded.audience,
            vec!["workspace-a".to_string(), "workspace-b".to_string()]
        );
        assert!(board_entry_visible_for_scope(
            &decoded,
            &BoardAudienceScope::Workspace("workspace-a".to_string())
        ));
        assert!(!board_entry_visible_for_scope(
            &decoded,
            &BoardAudienceScope::Workspace("workspace-c".to_string())
        ));
        assert!(!board_entry_visible_for_scope(
            &decoded,
            &BoardAudienceScope::Broadcast
        ));
        assert!(board_entry_visible_for_scope(
            &decoded,
            &BoardAudienceScope::All
        ));
    }

    #[test]
    fn board_entry_empty_audience_normalizes_to_absent() {
        let empty_audience = serde_json::json!({
            "id": "entry-1",
            "author_kind": "agent",
            "author": "Codex",
            "kind": "status",
            "body": "empty audience",
            "audience": [],
            "created_at": "2026-05-07T00:00:00Z",
            "updated_at": "2026-05-07T00:00:00Z"
        });

        let entry: BoardEntry = serde_json::from_value(empty_audience).unwrap();
        assert!(entry.audience.is_empty());

        let mut explicit_empty = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "explicit empty",
            None,
            None,
            vec![],
            vec![],
        );
        explicit_empty.audience = Vec::new();
        let encoded = serde_json::to_value(&explicit_empty).unwrap();
        assert!(encoded.get("audience").is_none());
    }

    #[test]
    fn board_audience_round_trips_through_hot_projection_and_segments() {
        let dir = tempfile::tempdir().unwrap();
        let scoped = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Claim,
            "workspace scoped",
            None,
            None,
            vec![],
            vec![],
        )
        .with_audience(vec!["workspace-a"]);
        let broadcast = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "broadcast",
            None,
            None,
            vec![],
            vec![],
        );
        let empty = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "empty audience",
            None,
            None,
            vec![],
            vec![],
        )
        .with_audience(Vec::<String>::new());

        post_entry(dir.path(), scoped).unwrap();
        post_entry(dir.path(), broadcast).unwrap();
        post_entry(dir.path(), empty).unwrap();

        let snapshot = load_snapshot(dir.path()).unwrap();
        assert_eq!(snapshot.board.entries.len(), 3);
        assert_eq!(
            snapshot.board.entries[0].audience,
            vec!["workspace-a".to_string()]
        );
        assert!(snapshot.board.entries[1].audience.is_empty());
        assert!(snapshot.board.entries[2].audience.is_empty());

        let scoped_snapshot = load_snapshot_for_scope(
            dir.path(),
            &BoardAudienceScope::Workspace("workspace-a".to_string()),
        )
        .unwrap();
        assert_eq!(
            scoped_snapshot
                .board
                .entries
                .iter()
                .map(|entry| entry.body.as_str())
                .collect::<Vec<_>>(),
            vec!["workspace scoped", "broadcast", "empty audience"]
        );

        let other_snapshot = load_snapshot_for_scope(
            dir.path(),
            &BoardAudienceScope::Workspace("workspace-b".to_string()),
        )
        .unwrap();
        assert_eq!(
            other_snapshot
                .board
                .entries
                .iter()
                .map(|entry| entry.body.as_str())
                .collect::<Vec<_>>(),
            vec!["broadcast", "empty audience"]
        );
    }

    #[test]
    fn board_entry_round_trips_typed_mentions() {
        let entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Question,
            "Can you confirm this?",
            None,
            None,
            vec![],
            vec![],
        )
        .with_mention(BoardMention::new(BoardMentionTargetKind::User, "akiojin").with_label("Akio"))
        .with_mention(BoardMention::new(BoardMentionTargetKind::Agent, "codex"));

        let encoded = serde_json::to_value(&entry).unwrap();

        assert_eq!(encoded["mentions"][0]["target_kind"], "user");
        assert_eq!(encoded["mentions"][0]["target"], "akiojin");
        assert_eq!(encoded["mentions"][0]["label"], "Akio");
        assert_eq!(encoded["mentions"][1]["target_kind"], "agent");
        assert_eq!(encoded["mentions"][1]["target"], "codex");

        let decoded: BoardEntry = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded.mentions, entry.mentions);
    }

    #[test]
    fn board_mention_parses_typed_reference() {
        let mention = BoardMention::from_str("session:sess-a3f2").unwrap();

        assert_eq!(mention.target_kind, BoardMentionTargetKind::Session);
        assert_eq!(mention.target, "sess-a3f2");
        assert_eq!(mention.typed_key(), "session:sess-a3f2");
    }

    #[test]
    fn board_mentions_normalize_trim_dedup_and_skip_empty_targets() {
        let values = vec![
            BoardMention::new(BoardMentionTargetKind::User, " akiojin ").with_label(" Akio "),
            BoardMention::new(BoardMentionTargetKind::User, "akiojin").with_label("Akio"),
            BoardMention::new(BoardMentionTargetKind::Agent, " codex "),
            BoardMention::new(BoardMentionTargetKind::Session, " "),
        ];

        let normalized = normalize_board_mentions(&values);

        assert_eq!(normalized.len(), 2);
        assert_eq!(normalized[0].typed_key(), "user:akiojin");
        assert_eq!(normalized[0].label.as_deref(), Some("Akio"));
        assert_eq!(normalized[1].typed_key(), "agent:codex");
        assert_eq!(normalized[1].label, None);
    }

    #[test]
    fn entry_visible_for_workspace_broadcast_audience_is_visible_from_anywhere() {
        let entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "broadcast",
            None,
            None,
            vec![],
            vec![],
        );

        assert!(entry_visible_for_workspace(&entry, Some("ws-1")));
        assert!(entry_visible_for_workspace(&entry, None));
    }

    #[test]
    fn entry_visible_for_workspace_matches_only_listed_audience() {
        let entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "scoped",
            None,
            None,
            vec![],
            vec![],
        )
        .with_audience(vec!["ws-1", "ws-2"]);

        assert!(entry_visible_for_workspace(&entry, Some("ws-1")));
        assert!(entry_visible_for_workspace(&entry, Some("ws-2")));
        assert!(!entry_visible_for_workspace(&entry, Some("ws-3")));
    }

    #[test]
    fn entry_visible_for_workspace_unassigned_excludes_non_broadcast() {
        let entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "scoped to ws-1",
            None,
            None,
            vec![],
            vec![],
        )
        .with_audience(vec!["ws-1"]);

        assert!(!entry_visible_for_workspace(&entry, None));
    }

    #[test]
    fn board_entry_audience_default_empty_and_legacy_compatible() {
        let legacy = serde_json::json!({
            "id": "entry-1",
            "author_kind": "agent",
            "author": "Codex",
            "kind": "status",
            "body": "legacy entry without audience",
            "created_at": "2026-05-07T00:00:00Z",
            "updated_at": "2026-05-07T00:00:00Z"
        });

        let entry: BoardEntry = serde_json::from_value(legacy).unwrap();

        assert!(entry.audience.is_empty());
    }

    #[test]
    fn board_entry_round_trips_audience_workspace_ids() {
        let entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "audienced status",
            None,
            None,
            vec![],
            vec![],
        )
        .with_audience(vec!["ws-1", "ws-2"]);

        let encoded = serde_json::to_value(&entry).unwrap();

        assert_eq!(encoded["audience"][0], "ws-1");
        assert_eq!(encoded["audience"][1], "ws-2");

        let decoded: BoardEntry = serde_json::from_value(encoded).unwrap();
        assert_eq!(
            decoded.audience,
            vec!["ws-1".to_string(), "ws-2".to_string()]
        );
    }

    #[test]
    fn board_entry_empty_audience_is_skipped_during_serialization() {
        let entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "broadcast entry",
            None,
            None,
            vec![],
            vec![],
        );

        let encoded = serde_json::to_value(&entry).unwrap();

        assert!(
            !encoded.as_object().unwrap().contains_key("audience"),
            "empty audience must be omitted to round-trip as absent (FR-093): {encoded}"
        );
    }

    #[test]
    fn board_entry_with_audience_workspace_appends_dedup_and_trims() {
        let entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "fan-out target",
            None,
            None,
            vec![],
            vec![],
        )
        .with_audience_workspace("  ws-a  ")
        .with_audience_workspace("ws-a")
        .with_audience_workspace("ws-b")
        .with_audience_workspace("   ");

        assert_eq!(entry.audience, vec!["ws-a".to_string(), "ws-b".to_string()]);
    }

    #[test]
    fn board_entry_targets_self_matches_legacy_targets_and_typed_mentions() {
        let legacy_target = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Question,
            "legacy target",
            None,
            None,
            vec![],
            vec![],
        )
        .with_target_owner("sess-a3f2");
        let typed_target = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Question,
            "typed target",
            None,
            None,
            vec![],
            vec![],
        )
        .with_mention(BoardMention::new(BoardMentionTargetKind::Agent, "codex"));
        let broadcast = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "broadcast",
            None,
            None,
            vec![],
            vec![],
        );

        let keys = vec!["sess-a3f2".to_string(), "agent:codex".to_string()];

        assert!(board_entry_targets_self(&legacy_target, &keys));
        assert!(board_entry_targets_self(&typed_target, &keys));
        assert!(!board_entry_targets_self(&broadcast, &keys));
    }

    #[test]
    fn legacy_events_jsonl_migrates_to_segments_on_first_load() {
        let dir = tempfile::tempdir().unwrap();
        let events_path = coordination_events_path(dir.path());
        let mut first = BoardEntry::new(
            AuthorKind::User,
            "user",
            BoardEntryKind::Request,
            "legacy first",
            None,
            None,
            vec![],
            vec![],
        );
        first.id = "entry-1".to_string();
        first.created_at = "2026-05-04T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        first.updated_at = first.created_at;
        let mut second = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "legacy second",
            None,
            None,
            vec![],
            vec![],
        );
        second.id = "entry-2".to_string();
        second.created_at = "2026-05-04T00:01:00Z".parse::<UtcTimestamp>().unwrap();
        second.updated_at = second.created_at;
        write_events(
            &events_path,
            &[
                CoordinationEvent::MessageAppended { entry: first },
                CoordinationEvent::MessageAppended { entry: second },
            ],
        );

        let snapshot = load_snapshot(dir.path()).unwrap();

        assert_eq!(
            snapshot
                .board
                .entries
                .iter()
                .map(|entry| entry.body.as_str())
                .collect::<Vec<_>>(),
            vec!["legacy first", "legacy second"]
        );
        assert!(!events_path.exists());
        let manifest = load_event_manifest(dir.path()).unwrap();
        assert_eq!(manifest.total_entries(), 2);
        assert_eq!(manifest.segments.len(), 1);
        assert!(coordination_events_segments_dir(dir.path())
            .join(&manifest.segments[0].file)
            .is_file());
    }

    #[test]
    fn rebuild_skips_legacy_agent_card_upsert_events() {
        use std::io::Write;

        let dir = tempfile::tempdir().unwrap();
        ensure_repo_local_files(dir.path()).unwrap();

        // Simulate an events.jsonl written by the pre-shared-chat code path.
        // The legacy `agent_card_upsert` line must be tolerated and simply
        // skipped — not treated as a parse error.
        let events_path = coordination_events_path(dir.path());
        {
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(&events_path)
                .unwrap();
            let entry = BoardEntry::new(
                AuthorKind::User,
                "user",
                BoardEntryKind::Request,
                "after legacy line",
                None,
                None,
                vec![],
                vec![],
            );
            let legacy = serde_json::json!({
                "type": "agent_card_upsert",
                "card": {
                    "agent_id": "codex",
                    "branch": "feature/legacy",
                    "updated_at": "2026-04-14T00:00:00Z"
                }
            });
            writeln!(file, "{}", legacy).unwrap();
            writeln!(
                file,
                "{}",
                serde_json::json!({
                    "type": "message_appended",
                    "entry": entry,
                })
            )
            .unwrap();
        }

        let rebuilt = rebuild_snapshot_from_events(&events_path).unwrap();
        assert_eq!(rebuilt.board.entries.len(), 1);
        assert_eq!(rebuilt.board.entries[0].body, "after legacy line");
    }

    #[test]
    fn post_entry_updates_event_log_and_board_projection() {
        let dir = tempfile::tempdir().unwrap();

        let snapshot = post_entry(
            dir.path(),
            BoardEntry::new(
                AuthorKind::User,
                "user",
                BoardEntryKind::Request,
                "Need a coordination surface",
                None,
                None,
                vec!["coordination".into()],
                vec![],
            ),
        )
        .unwrap();

        assert_eq!(snapshot.board.entries.len(), 1);
        assert_eq!(
            snapshot.board.entries[0].body,
            "Need a coordination surface"
        );
        let manifest = load_event_manifest(dir.path()).unwrap();
        let raw = std::fs::read_to_string(
            coordination_events_segments_dir(dir.path()).join(&manifest.segments[0].file),
        )
        .unwrap();
        assert!(raw.contains("\"type\":\"message_appended\""));
    }

    #[test]
    fn rebuild_snapshot_reconstructs_message_order_without_cards() {
        let dir = tempfile::tempdir().unwrap();

        append_event(
            dir.path(),
            &CoordinationEvent::MessageAppended {
                entry: BoardEntry::new(
                    AuthorKind::User,
                    "user",
                    BoardEntryKind::Request,
                    "Initial request",
                    None,
                    None,
                    vec![],
                    vec![],
                ),
            },
        )
        .unwrap();
        append_event(
            dir.path(),
            &CoordinationEvent::MessageAppended {
                entry: BoardEntry::new(
                    AuthorKind::Agent,
                    "Codex",
                    BoardEntryKind::Status,
                    "Investigating",
                    Some("running".into()),
                    None,
                    vec![],
                    vec![],
                ),
            },
        )
        .unwrap();

        let rebuilt = rebuild_snapshot_from_segments(dir.path()).unwrap();

        assert_eq!(rebuilt.board.entries.len(), 2);
        assert_eq!(rebuilt.board.entries[0].body, "Initial request");
        assert_eq!(rebuilt.board.entries[1].body, "Investigating");
    }

    #[test]
    fn hot_projection_keeps_latest_entries_with_history_cursor() {
        let dir = tempfile::tempdir().unwrap();

        let mut events = Vec::new();
        for idx in 0..(HOT_PROJECTION_ENTRY_LIMIT + 1) {
            let mut entry = BoardEntry::new(
                AuthorKind::Agent,
                "Codex",
                BoardEntryKind::Status,
                format!("entry-{idx}"),
                None,
                None,
                vec![],
                vec![],
            );
            entry.id = format!("entry-{idx}");
            entry.created_at = "2026-05-04T00:00:00Z".parse::<UtcTimestamp>().unwrap()
                + time::Duration::seconds(idx as i64);
            entry.updated_at = entry.created_at;
            events.push(CoordinationEvent::MessageAppended { entry });
        }
        write_prompt_board_fixture(&coordination_dir(dir.path()), &events);

        let snapshot = load_snapshot(dir.path()).unwrap();

        assert_eq!(snapshot.board.entries.len(), HOT_PROJECTION_ENTRY_LIMIT);
        assert!(snapshot.board.has_more_before);
        assert_eq!(snapshot.board.total_entries, HOT_PROJECTION_ENTRY_LIMIT + 1);
        assert_eq!(snapshot.board.oldest_entry_id.as_deref(), Some("entry-1"));
        assert_eq!(
            snapshot.board.newest_entry_id.as_deref(),
            Some(format!("entry-{HOT_PROJECTION_ENTRY_LIMIT}").as_str())
        );
    }

    #[test]
    fn board_entry_exists_checks_segment_history_outside_hot_projection() {
        let dir = tempfile::tempdir().unwrap();

        let mut events = Vec::new();
        for idx in 0..(HOT_PROJECTION_ENTRY_LIMIT + 1) {
            let mut entry = BoardEntry::new(
                AuthorKind::Agent,
                "Codex",
                BoardEntryKind::Status,
                format!("entry-{idx}"),
                None,
                None,
                vec![],
                vec![],
            );
            entry.id = format!("entry-{idx}");
            entry.created_at = "2026-05-04T00:00:00Z".parse::<UtcTimestamp>().unwrap()
                + time::Duration::seconds(idx as i64);
            entry.updated_at = entry.created_at;
            events.push(CoordinationEvent::MessageAppended { entry });
        }
        write_prompt_board_fixture(&coordination_dir(dir.path()), &events);

        let snapshot = load_snapshot(dir.path()).unwrap();
        assert!(!snapshot
            .board
            .entries
            .iter()
            .any(|entry| entry.id == "entry-0"));
        assert!(board_entry_exists(dir.path(), "entry-0").unwrap());
        let historical = load_board_entry(dir.path(), "entry-0")
            .unwrap()
            .expect("load entry outside hot projection");
        assert_eq!(historical.id, "entry-0");
        assert_eq!(historical.body, "entry-0");
        assert!(!board_entry_exists(dir.path(), "missing-entry").unwrap());
        assert!(load_board_entry(dir.path(), "missing-entry")
            .unwrap()
            .is_none());
    }

    #[test]
    fn append_event_to_segments_rotates_when_max_bytes_is_exceeded() {
        let dir = tempfile::tempdir().unwrap();
        ensure_repo_local_files(dir.path()).unwrap();

        for idx in 0..3 {
            let mut entry = BoardEntry::new(
                AuthorKind::Agent,
                "Codex",
                BoardEntryKind::Status,
                format!("entry-{idx}-{}", "x".repeat(80)),
                None,
                None,
                vec![],
                vec![],
            );
            entry.id = format!("entry-{idx}");
            entry.created_at = "2026-05-04T00:00:00Z".parse::<UtcTimestamp>().unwrap()
                + time::Duration::seconds(idx);
            entry.updated_at = entry.created_at;
            append_event_to_segments(
                dir.path(),
                &CoordinationEvent::MessageAppended { entry },
                128,
            )
            .unwrap();
        }

        let manifest = load_event_manifest(dir.path()).unwrap();
        assert!(
            manifest.segments.len() >= 2,
            "expected at least 2 segments, got {:?}",
            manifest.segments
        );
        assert_eq!(manifest.total_entries(), 3);
    }

    #[test]
    fn an_unfinished_event_neither_hides_nor_blocks_the_board() {
        let event = |id: &str| {
            let mut entry = BoardEntry::new(
                AuthorKind::Agent,
                "Codex",
                BoardEntryKind::Status,
                format!("本文 {id}"),
                None,
                None,
                vec![],
                vec![],
            );
            entry.id = id.into();
            CoordinationEvent::MessageAppended { entry }
        };
        let whole = serialized_event_line(&event("cut")).unwrap();
        // Cut inside the JSON, inside a UTF-8 character, and at the newline.
        let inside_character = whole.iter().position(|byte| *byte == 0xe6).unwrap() + 1;
        for (cut, survives) in [
            (20, false),
            (inside_character, false),
            (whole.len() - 1, true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            ensure_repo_local_files(dir.path()).unwrap();
            append_event(dir.path(), &event("before")).unwrap();
            let root = coordination_dir(dir.path());
            let manifest = load_event_manifest(dir.path()).unwrap();
            let active =
                coordination_events_segments_dir_from_root(&root).join(manifest.active_segment);
            OpenOptions::new()
                .append(true)
                .open(&active)
                .unwrap()
                .write_all(&whole[..cut])
                .unwrap();
            let ids = || {
                load_board_entries_from_segments_root(&root)
                    .unwrap()
                    .into_iter()
                    .map(|entry| entry.id)
                    .collect::<std::collections::BTreeSet<_>>()
            };
            let mut expected = std::collections::BTreeSet::from(["before".to_string()]);
            if survives {
                expected.insert("cut".into());
            }
            assert_eq!(ids(), expected, "cut at {cut}");

            append_event(dir.path(), &event("after")).unwrap();
            expected.insert("after".into());
            assert_eq!(ids(), expected, "cut at {cut}");
            let events = std::fs::read(&active).unwrap();
            assert_eq!(events.last(), Some(&b'\n'));
            assert_eq!(
                events.iter().filter(|byte| **byte == b'\n').count(),
                expected.len()
            );
        }
    }

    #[test]
    fn missing_manifest_and_projection_rebuild_from_existing_segments() {
        let dir = tempfile::tempdir().unwrap();
        ensure_repo_local_files(dir.path()).unwrap();

        for idx in 0..6 {
            let mut entry = BoardEntry::new(
                AuthorKind::Agent,
                "Codex",
                BoardEntryKind::Status,
                format!("entry-{idx}-{}", "x".repeat(80)),
                None,
                None,
                vec![],
                vec![],
            );
            entry.id = format!("entry-{idx}");
            entry.created_at = "2026-05-04T00:00:00Z".parse::<UtcTimestamp>().unwrap()
                + time::Duration::seconds(idx);
            entry.updated_at = entry.created_at;
            append_event_to_segments(
                dir.path(),
                &CoordinationEvent::MessageAppended { entry },
                128,
            )
            .unwrap();
        }
        std::fs::remove_file(coordination_events_manifest_path(dir.path())).unwrap();
        std::fs::remove_file(coordination_board_projection_path(dir.path())).unwrap();

        let snapshot = load_snapshot(dir.path()).unwrap();
        let manifest = load_event_manifest(dir.path()).unwrap();

        assert!(manifest.segments.len() >= 2);
        assert_eq!(manifest.total_entries(), 6);
        assert_eq!(snapshot.board.total_entries, 6);
        assert_eq!(
            snapshot
                .board
                .entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            vec!["entry-0", "entry-1", "entry-2", "entry-3", "entry-4", "entry-5"]
        );
    }

    #[test]
    fn post_entry_repairs_truncated_hot_projection_from_segments() {
        let dir = tempfile::tempdir().unwrap();

        for idx in 0..3 {
            let mut entry = BoardEntry::new(
                AuthorKind::Agent,
                "Codex",
                BoardEntryKind::Status,
                format!("entry-{idx}"),
                None,
                None,
                vec![],
                vec![],
            );
            entry.id = format!("entry-{idx}");
            entry.created_at = "2026-05-04T00:00:00Z".parse::<UtcTimestamp>().unwrap()
                + time::Duration::seconds(idx);
            entry.updated_at = entry.created_at;
            post_entry(dir.path(), entry).unwrap();
        }

        let mut truncated = load_snapshot(dir.path()).unwrap().board;
        truncated.entries = truncated.entries.split_off(2);
        truncated.oldest_entry_id = truncated.entries.first().map(|entry| entry.id.clone());
        truncated.newest_entry_id = truncated.entries.last().map(|entry| entry.id.clone());
        truncated.has_more_before = true;
        write_atomic_json(&coordination_board_projection_path(dir.path()), &truncated).unwrap();

        let mut appended = BoardEntry::new(
            AuthorKind::Agent,
            "Claude",
            BoardEntryKind::Status,
            "entry-3",
            None,
            None,
            vec![],
            vec![],
        );
        appended.id = "entry-3".to_string();
        appended.created_at = "2026-05-04T00:00:03Z".parse::<UtcTimestamp>().unwrap();
        appended.updated_at = appended.created_at;

        let snapshot = post_entry(dir.path(), appended).unwrap();

        assert_eq!(snapshot.board.total_entries, 4);
        assert!(!snapshot.board.has_more_before);
        assert_eq!(
            snapshot
                .board
                .entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            vec!["entry-0", "entry-1", "entry-2", "entry-3"]
        );
    }

    #[test]
    fn post_entry_imports_late_legacy_events_jsonl_and_repairs_projection() {
        let dir = tempfile::tempdir().unwrap();

        let mut first = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "segmented entry",
            None,
            None,
            vec![],
            vec![],
        );
        first.id = "entry-segmented".to_string();
        first.created_at = "2026-05-04T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        first.updated_at = first.created_at;
        post_entry(dir.path(), first).unwrap();

        let mut late_legacy = BoardEntry::new(
            AuthorKind::Agent,
            "Claude Code",
            BoardEntryKind::Decision,
            "late legacy entry",
            None,
            None,
            vec![],
            vec![],
        );
        late_legacy.id = "entry-late-legacy".to_string();
        late_legacy.created_at = "2026-05-04T00:01:00Z".parse::<UtcTimestamp>().unwrap();
        late_legacy.updated_at = late_legacy.created_at;
        write_events(
            &coordination_events_path(dir.path()),
            &[CoordinationEvent::MessageAppended {
                entry: late_legacy.clone(),
            }],
        );
        write_atomic_json(
            &coordination_board_projection_path(dir.path()),
            &build_hot_projection(vec![late_legacy], UtcTimestamp::now()),
        )
        .unwrap();

        let mut new_entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "new segmented entry",
            None,
            None,
            vec![],
            vec![],
        );
        new_entry.id = "entry-new".to_string();
        new_entry.created_at = "2026-05-04T00:02:00Z".parse::<UtcTimestamp>().unwrap();
        new_entry.updated_at = new_entry.created_at;

        let snapshot = post_entry(dir.path(), new_entry).unwrap();

        assert!(!coordination_events_path(dir.path()).exists());
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 3);
        assert_eq!(
            snapshot
                .board
                .entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            vec!["entry-segmented", "entry-late-legacy", "entry-new"]
        );
    }

    #[test]
    fn load_snapshot_imports_late_legacy_events_jsonl_and_repairs_projection() {
        let dir = tempfile::tempdir().unwrap();

        let mut segmented = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "segmented entry",
            None,
            None,
            vec![],
            vec![],
        );
        segmented.id = "entry-segmented".to_string();
        segmented.created_at = "2026-05-04T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        segmented.updated_at = segmented.created_at;
        post_entry(dir.path(), segmented).unwrap();

        let mut late_legacy = BoardEntry::new(
            AuthorKind::Agent,
            "Claude Code",
            BoardEntryKind::Decision,
            "late legacy entry",
            None,
            None,
            vec![],
            vec![],
        );
        late_legacy.id = "entry-late-legacy".to_string();
        late_legacy.created_at = "2026-05-04T00:01:00Z".parse::<UtcTimestamp>().unwrap();
        late_legacy.updated_at = late_legacy.created_at;
        write_events(
            &coordination_events_path(dir.path()),
            &[CoordinationEvent::MessageAppended {
                entry: late_legacy.clone(),
            }],
        );
        write_atomic_json(
            &coordination_board_projection_path(dir.path()),
            &build_hot_projection(vec![late_legacy], UtcTimestamp::now()),
        )
        .unwrap();

        let snapshot = load_snapshot(dir.path()).unwrap();

        assert!(!coordination_events_path(dir.path()).exists());
        assert_eq!(load_event_manifest(dir.path()).unwrap().total_entries(), 2);
        assert_eq!(
            snapshot
                .board
                .entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            vec!["entry-segmented", "entry-late-legacy"]
        );
    }

    #[test]
    fn backdated_late_legacy_import_is_not_repaired_repeatedly() {
        let dir = tempfile::tempdir().unwrap();

        let mut newer_segmented = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "newer segmented entry",
            None,
            None,
            vec![],
            vec![],
        );
        newer_segmented.id = "entry-newer-segmented".to_string();
        newer_segmented.created_at = "2026-05-04T00:02:00Z".parse::<UtcTimestamp>().unwrap();
        newer_segmented.updated_at = newer_segmented.created_at;
        post_entry(dir.path(), newer_segmented).unwrap();

        let mut older_legacy = BoardEntry::new(
            AuthorKind::Agent,
            "Claude Code",
            BoardEntryKind::Decision,
            "older late legacy entry",
            None,
            None,
            vec![],
            vec![],
        );
        older_legacy.id = "entry-older-legacy".to_string();
        older_legacy.created_at = "2026-05-04T00:01:00Z".parse::<UtcTimestamp>().unwrap();
        older_legacy.updated_at = older_legacy.created_at;
        write_events(
            &coordination_events_path(dir.path()),
            &[CoordinationEvent::MessageAppended {
                entry: older_legacy.clone(),
            }],
        );
        write_atomic_json(
            &coordination_board_projection_path(dir.path()),
            &build_hot_projection(vec![older_legacy], UtcTimestamp::now()),
        )
        .unwrap();

        let snapshot = load_snapshot(dir.path()).unwrap();
        let projection: BoardProjection =
            load_json_or_default(&coordination_board_projection_path(dir.path())).unwrap();
        let manifest = load_event_manifest(dir.path()).unwrap();

        assert_eq!(
            snapshot
                .board
                .entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            vec!["entry-older-legacy", "entry-newer-segmented"]
        );
        assert_eq!(
            manifest
                .segments
                .iter()
                .rev()
                .find(|segment| segment.entries > 0)
                .and_then(|segment| segment.last_entry_id.as_deref()),
            Some("entry-older-legacy")
        );
        assert_eq!(
            projection.newest_entry_id.as_deref(),
            Some("entry-newer-segmented")
        );
        assert!(!projection_needs_rebuild(&projection, &manifest));
    }

    #[test]
    fn load_entries_before_returns_older_entries_in_chronological_order() {
        let dir = tempfile::tempdir().unwrap();

        for idx in 0..5 {
            let mut entry = BoardEntry::new(
                AuthorKind::Agent,
                "Codex",
                BoardEntryKind::Status,
                format!("entry-{idx}"),
                None,
                None,
                vec![],
                vec![],
            );
            entry.id = format!("entry-{idx}");
            entry.created_at = "2026-05-04T00:00:00Z".parse::<UtcTimestamp>().unwrap()
                + time::Duration::seconds(idx);
            entry.updated_at = entry.created_at;
            post_entry(dir.path(), entry).unwrap();
        }

        let page = load_entries_before(dir.path(), Some("entry-3"), 2).unwrap();

        assert_eq!(
            page.entries
                .iter()
                .map(|entry| entry.body.as_str())
                .collect::<Vec<_>>(),
            vec!["entry-1", "entry-2"]
        );
        assert!(page.has_more_before);
    }

    #[test]
    fn concurrent_post_entry_preserves_all_records() {
        let dir = tempfile::tempdir().unwrap();
        let root = Arc::new(dir.path().to_path_buf());

        let mut handles = Vec::new();
        for idx in 0..8 {
            let root = Arc::clone(&root);
            handles.push(thread::spawn(move || {
                post_entry(
                    &root,
                    BoardEntry::new(
                        AuthorKind::User,
                        "user",
                        BoardEntryKind::Request,
                        format!("request-{idx}"),
                        None,
                        None,
                        vec![],
                        vec![],
                    ),
                )
                .unwrap();
            }));
        }

        for handle in handles {
            handle.join().unwrap();
        }

        let snapshot = load_snapshot(root.as_path()).unwrap();
        assert_eq!(snapshot.board.entries.len(), 8);
    }

    #[test]
    fn git_repo_without_origin_uses_project_scoped_coordination_dir() {
        let home = tempfile::tempdir().unwrap();
        let _home_guard = ScopedGwtHome::set(home.path());

        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init", "--quiet"]);

        let before = COORDINATION_GIT_SPAWNS.with(std::cell::Cell::get);
        assert_eq!(
            resolve_coordination_repo_root(&repo),
            Some(dunce::canonicalize(&repo).unwrap())
        );
        assert_eq!(
            COORDINATION_GIT_SPAWNS.with(std::cell::Cell::get),
            before,
            "exact Git metadata must not spawn repository discovery in a prompt"
        );

        let snapshot = load_snapshot(&repo).unwrap();
        assert!(snapshot.board.entries.is_empty());

        let project_dir = gwt_project_dir_for_repo_path(&repo).join("coordination");
        assert_eq!(coordination_dir(&repo), project_dir);
        assert!(project_dir.join(EVENTS_MANIFEST_FILE_NAME).exists());
        assert!(project_dir.join(EVENTS_SEGMENTS_DIR_NAME).is_dir());
        assert!(project_dir.join(BOARD_PROJECTION_FILE_NAME).exists());
        assert!(!legacy_coordination_dir(&repo).exists());
    }

    #[test]
    fn repeated_projection_writes_leave_no_tmp_files() {
        let dir = tempfile::tempdir().unwrap();

        for idx in 0..3 {
            post_entry(
                dir.path(),
                BoardEntry::new(
                    AuthorKind::User,
                    "user",
                    BoardEntryKind::Status,
                    format!("update-{idx}"),
                    None,
                    None,
                    Vec::new(),
                    Vec::new(),
                ),
            )
            .unwrap();
        }

        let mut names: Vec<String> = std::fs::read_dir(coordination_dir(dir.path()))
            .unwrap()
            .filter_map(std::result::Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();

        assert_eq!(
            names,
            vec![
                ".lock".to_string(),
                "board.latest.json".to_string(),
                ESCALATIONS_FILE_NAME.to_string(),
                "events".to_string(),
                "events.manifest.json".to_string(),
            ]
        );
    }

    #[test]
    fn migrate_legacy_coordination_dirs_merges_events_and_deletes_sources() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("home/.gwt/projects/repo-hash/coordination");
        let legacy_one = dir.path().join("repo/.gwt/coordination");
        let legacy_two = dir.path().join("wt/.gwt/coordination");

        std::fs::create_dir_all(&legacy_one).unwrap();
        std::fs::create_dir_all(&legacy_two).unwrap();

        let mut first = BoardEntry::new(
            AuthorKind::User,
            "user",
            BoardEntryKind::Request,
            "first",
            None,
            None,
            vec![],
            vec![],
        );
        first.created_at = "2026-04-14T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        first.updated_at = first.created_at;

        let mut second = BoardEntry::new(
            AuthorKind::Agent,
            "codex",
            BoardEntryKind::Status,
            "second",
            Some("running".into()),
            None,
            vec![],
            vec![],
        );
        second.created_at = "2026-04-14T00:01:00Z".parse::<UtcTimestamp>().unwrap();
        second.updated_at = second.created_at;

        write_events(
            legacy_one.join(EVENTS_FILE_NAME).as_path(),
            &[CoordinationEvent::MessageAppended { entry: second }],
        );
        write_events(
            legacy_two.join(EVENTS_FILE_NAME).as_path(),
            &[CoordinationEvent::MessageAppended { entry: first }],
        );

        migrate_legacy_coordination_dirs(&project_dir, &[legacy_one.clone(), legacy_two.clone()])
            .unwrap();

        migrate_legacy_event_log_to_segments(&project_dir).unwrap();
        let snapshot = rebuild_snapshot_from_segments_root(&project_dir).unwrap();
        assert_eq!(
            snapshot
                .board
                .entries
                .iter()
                .map(|entry| entry.body.as_str())
                .collect::<Vec<_>>(),
            vec!["first", "second"]
        );
        assert!(!legacy_one.exists());
        assert!(!legacy_two.exists());
        assert!(coordination_migration_marker_path(&project_dir).exists());
    }

    #[test]
    fn migrate_legacy_coordination_dirs_normalizes_legacy_board_post_events() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("home/.gwt/projects/repo-hash/coordination");
        let legacy_dir = dir.path().join("repo/.gwt/coordination");

        std::fs::create_dir_all(&legacy_dir).unwrap();

        let mut entry = BoardEntry::new(
            AuthorKind::Agent,
            "codex",
            BoardEntryKind::Status,
            "legacy board post",
            Some("waiting_input".into()),
            None,
            vec![],
            vec![],
        );
        entry.created_at = "2026-04-14T01:00:00Z".parse::<UtcTimestamp>().unwrap();
        entry.updated_at = entry.created_at;

        write_legacy_board_post(&legacy_dir.join(EVENTS_FILE_NAME), &entry);

        migrate_legacy_coordination_dirs(&project_dir, std::slice::from_ref(&legacy_dir)).unwrap();

        migrate_legacy_event_log_to_segments(&project_dir).unwrap();
        let manifest = load_event_manifest_from_dir(&project_dir).unwrap();
        let raw =
            std::fs::read_to_string(project_dir.join("events").join(&manifest.segments[0].file))
                .unwrap();
        assert!(raw.contains("\"type\":\"message_appended\""));
        assert!(!raw.contains("\"type\":\"board_post\""));

        let snapshot = rebuild_snapshot_from_segments_root(&project_dir).unwrap();
        assert_eq!(snapshot.board.entries.len(), 1);
        assert_eq!(snapshot.board.entries[0].body, "legacy board post");
        assert!(!legacy_dir.exists());
        assert!(coordination_migration_marker_path(&project_dir).exists());
    }

    #[test]
    fn workspace_home_with_child_bare_repo_shares_board_storage_with_worktree() {
        let workspace = tempfile::tempdir().unwrap();
        let gwt_home = tempfile::tempdir().unwrap();
        let _home_guard = ScopedGwtHome::set(gwt_home.path());
        let (_bare_repo, worktree) =
            make_workspace_home_with_child_bare_and_worktree(workspace.path());

        let entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "from linked worktree",
            None,
            None,
            vec![],
            vec![],
        );
        let entry_id = entry.id.clone();
        post_entry(&worktree, entry).unwrap();

        assert_eq!(
            coordination_dir(workspace.path()),
            coordination_dir(&worktree)
        );

        let snapshot = load_snapshot(workspace.path()).unwrap();
        assert!(
            snapshot
                .board
                .entries
                .iter()
                .any(|entry| entry.id == entry_id),
            "workspace home must read entries written from linked worktrees"
        );
        assert!(!legacy_coordination_dir(workspace.path()).exists());
    }

    #[test]
    fn workspace_home_legacy_coordination_is_migrated_to_project_scoped_board() {
        let workspace = tempfile::tempdir().unwrap();
        let gwt_home = tempfile::tempdir().unwrap();
        let _home_guard = ScopedGwtHome::set(gwt_home.path());
        let (_bare_repo, worktree) =
            make_workspace_home_with_child_bare_and_worktree(workspace.path());

        let entry = BoardEntry::new(
            AuthorKind::User,
            "You",
            BoardEntryKind::Status,
            "legacy workspace-home post",
            None,
            None,
            vec![],
            vec![],
        );
        let legacy_dir = legacy_coordination_dir(workspace.path());
        write_events(
            &legacy_dir.join(EVENTS_FILE_NAME),
            &[CoordinationEvent::MessageAppended {
                entry: entry.clone(),
            }],
        );

        let snapshot = load_snapshot(workspace.path()).unwrap();

        assert_eq!(
            coordination_dir(workspace.path()),
            coordination_dir(&worktree)
        );
        assert!(
            snapshot
                .board
                .entries
                .iter()
                .any(|actual| actual.id == entry.id),
            "workspace-home legacy Board entry must migrate into project-scoped storage"
        );
        assert!(!legacy_dir.exists());
    }

    fn make_workspace_home_with_child_bare_and_worktree(
        workspace_home: &Path,
    ) -> (std::path::PathBuf, std::path::PathBuf) {
        std::fs::create_dir_all(workspace_home).unwrap();
        let seed = workspace_home.join(".seed");
        let bare_repo = workspace_home.join("gwt.git");
        let worktree = workspace_home.join("work").join("feature");

        run_git(
            workspace_home,
            &["init", "--initial-branch=main", seed.to_str().unwrap()],
        );
        run_git(&seed, &["config", "user.email", "test@example.com"]);
        run_git(&seed, &["config", "user.name", "Test User"]);
        std::fs::write(seed.join("README.md"), "# gwt\n").unwrap();
        run_git(&seed, &["add", "README.md"]);
        run_git(&seed, &["commit", "-m", "init"]);
        run_git(
            workspace_home,
            &[
                "clone",
                "--bare",
                seed.to_str().unwrap(),
                bare_repo.to_str().unwrap(),
            ],
        );
        run_git(
            &bare_repo,
            &[
                "remote",
                "set-url",
                "origin",
                "https://github.com/example/gwt.git",
            ],
        );
        std::fs::create_dir_all(worktree.parent().unwrap()).unwrap();
        run_git(
            &bare_repo,
            &["worktree", "add", worktree.to_str().unwrap(), "main"],
        );

        (bare_repo, worktree)
    }

    fn run_git(cwd: &Path, args: &[&str]) {
        let mut cmd = coordination_git_command();
        cmd.args(args).current_dir(cwd);
        let output = cmd.output().expect("git command");
        assert!(
            output.status.success(),
            "git {:?} failed in {}: {}",
            args,
            cwd.display(),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn write_events(path: &std::path::Path, events: &[CoordinationEvent]) {
        let parent = path.parent().unwrap();
        std::fs::create_dir_all(parent).unwrap();
        let mut file = std::fs::File::create(path).unwrap();
        for event in events {
            serde_json::to_writer(&mut file, event).unwrap();
            file.write_all(b"\n").unwrap();
        }
    }

    fn write_prompt_board_fixture(coordination_root: &Path, events: &[CoordinationEvent]) -> u64 {
        let segment_file = initial_segment_file_name();
        let segments_dir = coordination_events_segments_dir_from_root(coordination_root);
        std::fs::create_dir_all(&segments_dir).unwrap();
        let segment_path = segments_dir.join(&segment_file);
        let mut file = std::fs::File::create(&segment_path).unwrap();
        let mut segment = EventSegmentMeta {
            file: segment_file.clone(),
            entries: 0,
            bytes: 0,
            first_created_at: None,
            last_created_at: None,
            max_updated_at: None,
            first_entry_id: None,
            last_entry_id: None,
        };
        for event in events {
            let bytes = serialized_event_line(event).unwrap();
            file.write_all(&bytes).unwrap();
            update_segment_meta(&mut segment, event, bytes.len() as u64);
        }
        file.flush().unwrap();
        let stored_bytes = segment.bytes;
        write_event_manifest(
            coordination_root,
            &EventSegmentManifest {
                version: EVENT_MANIFEST_VERSION,
                active_segment: segment_file,
                segments: vec![segment],
                updated_at: UtcTimestamp::now(),
            },
        )
        .unwrap();
        stored_bytes
    }

    #[test]
    fn prompt_board_tail_reads_rollover_without_repair_and_retries_partial_append() {
        let dir = tempfile::tempdir().unwrap();
        let root = legacy_coordination_dir(dir.path());
        let base = "2026-10-14T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        let make_event = |index| {
            let mut entry = BoardEntry::new(
                AuthorKind::Agent,
                "Codex",
                BoardEntryKind::Status,
                "投稿",
                None,
                None,
                vec![],
                vec![],
            );
            entry.id = format!("entry-{index}");
            entry.created_at = base + time::Duration::seconds(index);
            entry.updated_at = entry.created_at;
            CoordinationEvent::MessageAppended { entry }
        };
        write_prompt_board_fixture(&root, &[make_event(1)]);
        // Neither a corrupt/stale manifest nor a stale projection is a reason
        // to repair all history or miss a committed rollover on a prompt.
        let manifest = coordination_events_manifest_path_from_root(&root);
        std::fs::write(&manifest, b"broken manifest").unwrap();
        let path = coordination_events_segments_dir_from_root(&root).join(segment_file_name(2));
        let mut file = File::create(&path).unwrap();
        file.write_all(&serialized_event_line(&make_event(2)).unwrap())
            .unwrap();
        let pending = serialized_event_line(&make_event(3)).unwrap();
        let split = pending.len() / 2;
        file.write_all(&pending[..split]).unwrap();
        file.flush().unwrap();
        let _deadline = crate::operation_deadline::ScopedOperationDeadline::enter(
            // test-hygiene: allow-wall-clock-deadline HANG_GUARD only bounds a wedged rollover fixture.
            std::time::Instant::now() + crate::deadline_budget::HANG_GUARD,
        );
        let load = || {
            LocalProvider.load_prompt_reminder_for_repo_hash(
                dir.path(),
                None,
                PromptBoardReadRequest {
                    diff_since: base,
                    cursor: None,
                    scope: &BoardAudienceScope::All,
                    status_author: "Codex",
                    status_kind: &BoardEntryKind::Status,
                    status_since: base,
                },
            )
        };
        let partial = load().unwrap();
        assert_eq!(partial.recent_entries.len(), 2);
        assert_eq!(partial.recent_entries.last().unwrap().id, "entry-2");
        assert!(partial.retry_from_previous_cursor);
        assert_eq!(
            partial.next_cursor,
            Some(PromptBoardCursor {
                segment: Some(segment_file_name(2)),
                offset: file.metadata().unwrap().len() - split as u64,
            })
        );
        file.write_all(&pending[split..]).unwrap();
        file.flush().unwrap();
        let complete = load().unwrap();
        assert_eq!(complete.recent_entries.len(), 3);
        assert!(!complete.retry_from_previous_cursor);
        assert_eq!(
            complete.next_cursor.as_ref().unwrap().offset,
            file.metadata().unwrap().len()
        );
        assert_eq!(
            complete.latest_own_status_at,
            Some(base + time::Duration::seconds(3))
        );
        assert_eq!(std::fs::read(&manifest).unwrap(), b"broken manifest");
    }

    #[test]
    fn prompt_board_tail_bounds_reads_with_twelve_thousand_entries() {
        let dir = tempfile::tempdir().unwrap();
        let root = legacy_coordination_dir(dir.path());
        let base = "2026-10-14T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        let events = (0..12_000)
            .map(|index| {
                let mut entry = BoardEntry::new(
                    AuthorKind::Agent,
                    "Codex",
                    BoardEntryKind::Status,
                    "x".repeat(1024),
                    None,
                    None,
                    vec![],
                    vec![],
                );
                entry.id = format!("fixture-{index}");
                entry.created_at = base + time::Duration::seconds(index);
                entry.updated_at = entry.created_at;
                CoordinationEvent::MessageAppended { entry }
            })
            .collect::<Vec<_>>();
        write_prompt_board_fixture(&root, &events);
        reset_prompt_board_read_test_counters();
        let started = std::time::Instant::now();
        // A deadline selects the bounded prompt path. The decode count below
        // proves the bound; elapsed time is printed for diagnosis only, because
        // a latency threshold here measures host load.
        let _deadline = crate::operation_deadline::ScopedOperationDeadline::enter(
            // test-hygiene: allow-wall-clock-deadline HANG_GUARD only bounds a wedged 12,000-entry fixture.
            started + crate::deadline_budget::HANG_GUARD,
        );
        let read = LocalProvider
            .load_prompt_reminder_for_repo_hash(
                dir.path(),
                None,
                PromptBoardReadRequest {
                    diff_since: base,
                    cursor: None,
                    scope: &BoardAudienceScope::All,
                    status_author: "Codex",
                    status_kind: &BoardEntryKind::Status,
                    status_since: base,
                },
            )
            .unwrap();
        let elapsed = started.elapsed();
        let decoded = prompt_board_read_test_counters().event_decodes;
        eprintln!("12,000-entry prompt Board read: {elapsed:?}, decoded={decoded}");
        assert_eq!(decoded, PROMPT_BOARD_ENTRY_LIMIT);
        assert_eq!(read.recent_entries.len(), PROMPT_BOARD_ENTRY_LIMIT);
        assert_eq!(read.recent_entries.last().unwrap().id, "fixture-11999");
    }

    #[test]
    fn prompt_board_read_materializes_large_history_once_for_every_local_scope() {
        let dir = tempfile::tempdir().unwrap();
        let coordination_root = legacy_coordination_dir(dir.path());
        let base = "2026-07-24T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        let status_since = base;
        let diff_since = base + time::Duration::seconds(400);
        let large_payload = "x".repeat(9 * 1024);
        let mut events = Vec::with_capacity(HOT_PROJECTION_ENTRY_LIMIT + 1);

        let mut target = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            format!("recent status outside hot projection {large_payload}"),
            None,
            None,
            vec![],
            vec![],
        )
        .with_audience(vec!["workspace-other"]);
        target.id = "target-status".to_string();
        target.created_at = base + time::Duration::seconds(1);
        target.updated_at = target.created_at;
        events.push(CoordinationEvent::MessageAppended { entry: target });

        for index in 1..=HOT_PROJECTION_ENTRY_LIMIT {
            let mut entry = BoardEntry::new(
                AuthorKind::Agent,
                "Claude",
                BoardEntryKind::Status,
                format!("filler-{index:04} {large_payload}"),
                None,
                None,
                vec![],
                vec![],
            );
            entry.id = format!("entry-{index:04}");
            entry.created_at = base + time::Duration::seconds(index as i64);
            entry.updated_at = entry.created_at;
            entry.audience = match index % 3 {
                0 => Vec::new(),
                1 => vec!["workspace-current".to_string()],
                _ => vec!["workspace-other".to_string()],
            };
            events.push(CoordinationEvent::MessageAppended { entry });
        }

        let stored_bytes = write_prompt_board_fixture(&coordination_root, &events);
        assert!(
            stored_bytes > 4 * 1024 * 1024,
            "fixture must exceed the production-size threshold"
        );

        let cases = [
            (BoardAudienceScope::All, 100),
            (BoardAudienceScope::Broadcast, 33),
            (
                BoardAudienceScope::Workspace("workspace-current".to_string()),
                66,
            ),
        ];
        for (scope, expected_entries) in cases {
            reset_prompt_board_read_test_counters();
            let read = load_prompt_reminder(
                dir.path(),
                diff_since,
                &scope,
                "Codex",
                &BoardEntryKind::Status,
                status_since,
            )
            .unwrap();

            assert_eq!(read.recent_entries.len(), expected_entries);
            assert!(read.has_recent_own_status);
            assert!(read
                .recent_entries
                .iter()
                .all(|entry| entry.updated_at > diff_since));
            assert!(!read
                .recent_entries
                .iter()
                .any(|entry| entry.id == "entry-0400"));
            let counters = prompt_board_read_test_counters();
            assert_eq!(
                (counters.history_materializations, counters.event_decodes),
                (1, events.len()),
                "one prompt read must materialize and decode history exactly once"
            );
        }
    }

    #[test]
    fn prompt_board_read_checks_the_operation_deadline_while_decoding_a_segment() {
        let dir = tempfile::tempdir().unwrap();
        let coordination_root = legacy_coordination_dir(dir.path());
        let base = "2026-08-29T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "deadline fixture",
            None,
            None,
            vec![],
            vec![],
        );
        entry.created_at = base;
        entry.updated_at = base;
        write_prompt_board_fixture(
            &coordination_root,
            &[CoordinationEvent::MessageAppended { entry }],
        );
        let now = std::time::Instant::now();
        let _clock = crate::operation_deadline::ScopedOperationClock::set(now);
        let _deadline = crate::operation_deadline::ScopedOperationDeadline::enter(now);

        let error = load_prompt_reminder(
            dir.path(),
            UtcTimestamp::UNIX_EPOCH,
            &BoardAudienceScope::All,
            "Codex",
            &BoardEntryKind::Status,
            UtcTimestamp::UNIX_EPOCH,
        )
        .expect_err("an expired Board deadline must stop segment decoding");

        assert!(error.to_string().contains("deadline expired"), "{error}");
    }

    #[test]
    fn prompt_board_read_uses_one_segment_snapshot_even_when_hot_projection_exists() {
        let dir = tempfile::tempdir().unwrap();
        let coordination_root = legacy_coordination_dir(dir.path());
        let base = "2026-07-24T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut entries = Vec::new();
        for index in 1..=3 {
            let mut entry = BoardEntry::new(
                AuthorKind::Agent,
                if index == 3 { "Codex" } else { "Claude" },
                BoardEntryKind::Status,
                format!("status-{index}"),
                None,
                None,
                vec![],
                vec![],
            );
            entry.id = format!("entry-{index}");
            entry.created_at = base + time::Duration::seconds(index);
            entry.updated_at = entry.created_at;
            entries.push(entry);
        }
        let events = entries
            .iter()
            .cloned()
            .map(|entry| CoordinationEvent::MessageAppended { entry })
            .collect::<Vec<_>>();
        write_prompt_board_fixture(&coordination_root, &events);
        write_atomic_json(
            &coordination_root.join(BOARD_PROJECTION_FILE_NAME),
            &build_hot_projection(entries, base + time::Duration::seconds(4)),
        )
        .unwrap();
        reset_prompt_board_read_test_counters();

        let read = load_prompt_reminder(
            dir.path(),
            base + time::Duration::seconds(10),
            &BoardAudienceScope::All,
            "Codex",
            &BoardEntryKind::Status,
            base,
        )
        .unwrap();

        assert!(read.recent_entries.is_empty());
        assert!(read.has_recent_own_status);
        assert_eq!(
            read.latest_own_status_at,
            Some(base + time::Duration::seconds(3))
        );
        let counters = prompt_board_read_test_counters();
        assert_eq!(counters.history_materializations, 1);
        assert_eq!(counters.event_decodes, events.len());
    }

    #[test]
    fn prompt_board_read_uses_one_prepared_root_and_skips_migrated_git_discovery() {
        let home = tempfile::tempdir().unwrap();
        let _home_guard = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init", "--quiet"]);
        ensure_repo_local_files(&repo).unwrap();
        let project_dir = gwt_project_dir_for_repo_path(&repo).join("coordination");
        assert!(coordination_migration_marker_path(&project_dir).exists());
        reset_prompt_board_read_test_counters();

        let _ = load_prompt_reminder(
            &repo,
            UtcTimestamp::UNIX_EPOCH,
            &BoardAudienceScope::All,
            "Codex",
            &BoardEntryKind::Status,
            UtcTimestamp::UNIX_EPOCH,
        )
        .unwrap();

        let counters = prompt_board_read_test_counters();
        assert_eq!(
            (
                counters.coordination_root_resolutions,
                counters.legacy_discovery_processes,
                counters.history_materializations,
            ),
            (1, 0, 1)
        );
    }

    #[test]
    fn prompt_board_read_uses_session_repo_hash_without_git_root_resolution() {
        let home = tempfile::tempdir().unwrap();
        let _home_guard = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init", "--quiet"]);
        ensure_repo_local_files(&repo).unwrap();
        let project_dir = gwt_project_dir_for_repo_path(&repo);
        let repo_hash = project_dir
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap();
        reset_prompt_board_read_test_counters();

        let _ = load_prompt_reminder_for_repo_hash(
            &repo,
            Some(repo_hash),
            UtcTimestamp::UNIX_EPOCH,
            &BoardAudienceScope::All,
            "Codex",
            &BoardEntryKind::Status,
            UtcTimestamp::UNIX_EPOCH,
        )
        .unwrap();

        let counters = prompt_board_read_test_counters();
        assert_eq!(
            (
                counters.coordination_root_resolutions,
                counters.legacy_discovery_processes,
                counters.history_materializations,
            ),
            (0, 0, 1)
        );
    }

    #[test]
    fn prompt_reminder_state_uses_session_repo_hash_without_git_root_resolution() {
        let home = tempfile::tempdir().unwrap();
        let _home_guard = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init", "--quiet"]);
        ensure_repo_local_files(&repo).unwrap();
        let project_dir = gwt_project_dir_for_repo_path(&repo);
        let repo_hash = project_dir
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap();
        let expected = RemindersState {
            last_injected_at: UtcTimestamp::from_unix_seconds(42),
            ..RemindersState::default()
        };
        reset_prompt_board_read_test_counters();

        write_reminders_state_for_repo_hash(&repo, Some(repo_hash), "session-1", &expected)
            .unwrap();
        let actual =
            load_reminders_state_for_repo_hash(&repo, Some(repo_hash), "session-1").unwrap();

        assert_eq!(actual, expected);
        assert_eq!(
            prompt_board_read_test_counters().coordination_root_resolutions,
            0
        );
    }

    #[test]
    fn prompt_reminder_stale_repo_hash_keeps_board_and_sidecar_in_current_scope() {
        let home = tempfile::tempdir().unwrap();
        let _home_guard = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init", "--quiet"]);
        run_git(
            &repo,
            &[
                "remote",
                "add",
                "origin",
                "https://example.com/old/repo.git",
            ],
        );
        ensure_repo_local_files(&repo).unwrap();
        let stale_hash = crate::paths::project_scope_hash(&repo);
        run_git(
            &repo,
            &[
                "remote",
                "set-url",
                "origin",
                "https://example.com/current/repo.git",
            ],
        );
        ensure_repo_local_files(&repo).unwrap();
        let expected = RemindersState {
            last_injected_at: UtcTimestamp::from_unix_seconds(42),
            ..RemindersState::default()
        };
        write_reminders_state(&repo, "session-1", &expected).unwrap();
        let entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "current scope",
            None,
            None,
            vec![],
            vec![],
        );
        post_entry(&repo, entry.clone()).unwrap();
        let since = UtcTimestamp::UNIX_EPOCH;
        let board = load_prompt_reminder_for_repo_hash(
            &repo,
            Some(stale_hash.as_str()),
            since,
            &BoardAudienceScope::All,
            "Codex",
            &BoardEntryKind::Status,
            since,
        )
        .unwrap();
        assert_eq!(board.recent_entries, vec![entry]);
        assert!(board.has_recent_own_status);
        assert_eq!(
            load_reminders_state_for_repo_hash(&repo, Some(stale_hash.as_str()), "session-1",)
                .unwrap(),
            expected
        );
        let nested = repo.join("src/nested");
        std::fs::create_dir_all(&nested).unwrap();
        assert_eq!(
            migrated_project_coordination_root(&nested, Some(stale_hash.as_str())),
            migrated_project_coordination_root(&repo, Some(stale_hash.as_str())),
            "nested cwd must use the same read-only resolver, without git fallback",
        );
        let bare = repo.join("cache/repo.git");
        std::fs::create_dir_all(&bare).unwrap();
        run_git(&bare, &["init", "--bare", "--quiet"]);
        ensure_repo_local_files(&bare).unwrap();
        assert_eq!(
            migrated_project_coordination_root(&bare, Some(stale_hash.as_str())),
            Some(coordination_dir(&bare)),
            "a nested bare repository must not inherit the outer repository scope",
        );
        let updated = RemindersState {
            last_injected_at: Some(UtcTimestamp::now()),
            ..expected
        };
        write_reminders_state_for_repo_hash(
            &repo,
            Some(stale_hash.as_str()),
            "session-1",
            &updated,
        )
        .unwrap();
        assert_eq!(load_reminders_state(&repo, "session-1").unwrap(), updated);
    }

    #[test]
    fn startup_common_dir_coordination_reuses_metadata_for_six_requests() {
        let repo = tempfile::tempdir().unwrap();
        run_git(repo.path(), &["init", "--quiet"]);
        let expected = dunce::canonicalize(repo.path()).unwrap();
        COORDINATION_GIT_SPAWNS.with(|count| count.set(0));
        for _ in 0..6 {
            assert_eq!(
                resolve_coordination_repo_root(repo.path()),
                Some(expected.clone())
            );
        }
        assert_eq!(COORDINATION_GIT_SPAWNS.with(std::cell::Cell::get), 0);
    }

    #[test]
    fn startup_common_dir_coordination_fallback_is_logged_and_scrubs_env() {
        const REPO: &str = "GWT_TEST_COORDINATION_GIT_REPO";
        if let Some(repo) = std::env::var_os(REPO).map(PathBuf::from) {
            let before = crate::process::thread_git_spawn_count();
            assert_eq!(
                resolve_coordination_repo_root(&repo.join("nested")),
                Some(dunce::canonicalize(&repo).unwrap())
            );
            assert_eq!(crate::process::thread_git_spawn_count() - before, 1);
            return;
        }
        let repo = tempfile::tempdir().unwrap();
        run_git(repo.path(), &["init", "--quiet"]);
        let nested = repo.path().join("nested");
        std::fs::create_dir(&nested).unwrap();
        let foreign = tempfile::tempdir().unwrap();
        run_git(foreign.path(), &["init", "--quiet"]);
        let output = crate::process::hidden_command(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "coordination::tests::startup_common_dir_coordination_fallback_is_logged_and_scrubs_env",
            ])
            .env(REPO, repo.path())
            .env("GIT_DIR", foreign.path().join(".git"))
            .output()
            .expect("run isolated coordination repository fixture");
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "isolated coordination repository fixture failed: {output:?}"
        );
    }

    #[test]
    fn coordination_root_cache_invalidates_moved_and_deleted_worktrees() {
        let workspace = tempfile::tempdir().unwrap();
        let (bare, worktree) = make_workspace_home_with_child_bare_and_worktree(workspace.path());
        let expected = dunce::canonicalize(&bare).unwrap();
        assert_eq!(coordination_repo_root(&worktree), Some(expected.clone()));
        COORDINATION_GIT_SPAWNS.with(|count| count.set(0));
        assert_eq!(coordination_repo_root(&worktree), Some(expected.clone()));
        assert_eq!(COORDINATION_GIT_SPAWNS.with(std::cell::Cell::get), 0);

        let moved = workspace.path().join("work/moved");
        run_git(
            &bare,
            &[
                "worktree",
                "move",
                worktree.to_str().unwrap(),
                moved.to_str().unwrap(),
            ],
        );
        assert_eq!(
            coordination_repo_root(&worktree),
            None,
            "the old path must be invalidated"
        );
        assert_eq!(coordination_repo_root(&moved), Some(expected));
        run_git(&bare, &["worktree", "remove", moved.to_str().unwrap()]);
        assert_eq!(
            coordination_repo_root(&moved),
            None,
            "a removed worktree must not retain its root"
        );

        std::fs::create_dir_all(&worktree).unwrap();
        run_git(&worktree, &["init", "--quiet"]);
        assert_eq!(
            coordination_repo_root(&worktree),
            Some(dunce::canonicalize(&worktree).unwrap()),
            "reusing a deleted path must resolve the new repository"
        );
    }

    #[test]
    fn coordination_root_cache_invalidates_changed_git_link() {
        let workspace = tempfile::tempdir().unwrap();
        let (bare, worktree) = make_workspace_home_with_child_bare_and_worktree(workspace.path());
        assert_eq!(
            coordination_repo_root(&worktree),
            Some(dunce::canonicalize(&bare).unwrap())
        );
        let replacement = workspace.path().join("replacement.git");
        std::fs::create_dir_all(&replacement).unwrap();
        run_git(&replacement, &["init", "--bare", "--quiet"]);
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", replacement.display()),
        )
        .unwrap();
        assert_eq!(
            coordination_repo_root(&worktree),
            Some(dunce::canonicalize(&replacement).unwrap())
        );
        std::fs::rename(&replacement, workspace.path().join("moved-replacement.git")).unwrap();
        assert_eq!(
            coordination_repo_root(&worktree),
            None,
            "a missing Git target must invalidate the cache even if the worktree still exists"
        );
    }

    #[test]
    fn coordination_root_cache_board_mutation_git_spawn_measurement() {
        let home = tempfile::tempdir().unwrap();
        let _home_guard = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init", "--quiet"]);
        COORDINATION_GIT_SPAWNS.with(|count| count.set(0));
        post_entry(&repo, scoped_seed_entry("cold".into(), "workspace")).unwrap();
        let cold = COORDINATION_GIT_SPAWNS.with(std::cell::Cell::get);
        COORDINATION_GIT_SPAWNS.with(|count| count.set(0));
        post_entry(&repo, scoped_seed_entry("warm".into(), "workspace")).unwrap();
        let warm = COORDINATION_GIT_SPAWNS.with(std::cell::Cell::get);
        println!("Board mutation Git spawns: cold={cold}, warm={warm}");
        assert_eq!(warm, 0, "one subsequent Board mutation must not spawn Git");
    }

    #[test]
    fn steady_state_board_reads_start_no_git_process() {
        // Issue #4406: every GUI Board refresh used to run `git rev-parse`
        // per path helper plus `git worktree list` over every worktree, even
        // after the legacy migration had completed.
        let home = tempfile::tempdir().unwrap();
        let _home_guard = ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init", "--quiet"]);
        load_snapshot(&repo).unwrap();
        assert!(coordination_migration_marker_path(&coordination_dir(&repo)).exists());

        COORDINATION_GIT_SPAWNS.with(|count| count.set(0));
        for _ in 0..3 {
            load_snapshot(&repo).unwrap();
        }
        load_snapshot_for_scope(&repo, &BoardAudienceScope::Workspace("w".to_string())).unwrap();

        assert_eq!(COORDINATION_GIT_SPAWNS.with(std::cell::Cell::get), 0);
    }

    fn scoped_seed_entry(body: String, audience: &str) -> BoardEntry {
        BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            body,
            None,
            None,
            vec![],
            vec![],
        )
        .with_audience(vec![audience])
    }

    fn entry_ids(board: &BoardProjection) -> Vec<&str> {
        board
            .entries
            .iter()
            .map(|entry| entry.id.as_str())
            .collect()
    }

    #[test]
    fn scoped_board_refresh_after_a_post_never_rescans_history_at_any_board_size() {
        // Issue #4406 AC-2: the per-post cost of a scoped Board refresh must
        // not grow with the Board size. A refresh after a post is served from
        // the bounded hot projection; only a cold start rescans the history.
        let scope = BoardAudienceScope::Workspace("workspace-a".to_string());
        for total in [500_usize, 2_000, 5_000] {
            let dir = tempfile::tempdir().unwrap();
            let base = UtcTimestamp::now() - time::Duration::hours(2);
            let events = (0..total)
                .map(|idx| {
                    let audience = if idx % 2 == 0 {
                        "workspace-a"
                    } else {
                        "workspace-b"
                    };
                    let mut entry = scoped_seed_entry(format!("seed {idx}"), audience);
                    entry.created_at = base + time::Duration::milliseconds(idx as i64);
                    entry.updated_at = entry.created_at;
                    CoordinationEvent::MessageAppended { entry }
                })
                .collect::<Vec<_>>();
            write_prompt_board_fixture(&legacy_coordination_dir(dir.path()), &events);

            let (view, refresh) = refresh_scoped_board_view(dir.path(), &scope, None).unwrap();
            assert_eq!(refresh, ScopedBoardRefresh::Rebuilt, "board size {total}");
            let (mut view, refresh) =
                refresh_scoped_board_view(dir.path(), &scope, Some(view)).unwrap();
            assert_eq!(refresh, ScopedBoardRefresh::Unchanged, "board size {total}");

            for post in 0..4 {
                let audience = if post % 2 == 0 {
                    "workspace-a"
                } else {
                    "workspace-b"
                };
                post_entry(
                    dir.path(),
                    scoped_seed_entry(format!("live {post}"), audience),
                )
                .unwrap();
                let (next, refresh) =
                    refresh_scoped_board_view(dir.path(), &scope, Some(view)).unwrap();
                assert_eq!(
                    refresh,
                    ScopedBoardRefresh::Appended,
                    "board size {total}, post {post}"
                );
                let full = load_snapshot_for_scope(dir.path(), &scope).unwrap().board;
                assert_eq!(
                    entry_ids(&next.board),
                    entry_ids(&full),
                    "board size {total}"
                );
                assert_eq!(next.board.total_entries, full.total_entries);
                assert_eq!(next.board.has_more_before, full.has_more_before);
                view = next;
            }
        }
    }

    #[test]
    fn scoped_board_refresh_rebuilds_when_the_scope_changes_or_history_is_backdated() {
        let dir = tempfile::tempdir().unwrap();
        post_entry(
            dir.path(),
            scoped_seed_entry("a".to_string(), "workspace-a"),
        )
        .unwrap();
        let scope_a = BoardAudienceScope::Workspace("workspace-a".to_string());
        let scope_b = BoardAudienceScope::Workspace("workspace-b".to_string());
        let (view, _) = refresh_scoped_board_view(dir.path(), &scope_a, None).unwrap();

        let (_, refresh) =
            refresh_scoped_board_view(dir.path(), &scope_b, Some(view.clone())).unwrap();
        assert_eq!(refresh, ScopedBoardRefresh::Rebuilt);

        let mut backdated = scoped_seed_entry("backdated".to_string(), "workspace-a");
        backdated.created_at = UtcTimestamp::now() - time::Duration::days(30);
        backdated.updated_at = backdated.created_at;
        post_entry(dir.path(), backdated).unwrap();
        let (next, refresh) = refresh_scoped_board_view(dir.path(), &scope_a, Some(view)).unwrap();
        assert_eq!(refresh, ScopedBoardRefresh::Rebuilt);
        let full = load_snapshot_for_scope(dir.path(), &scope_a).unwrap().board;
        assert_eq!(entry_ids(&next.board), entry_ids(&full));
    }

    #[test]
    fn load_entries_since_returns_only_newer_entries() {
        let dir = tempfile::tempdir().unwrap();

        let mut old_entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "old post",
            None,
            None,
            vec![],
            vec![],
        );
        old_entry.created_at = "2026-04-14T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        old_entry.updated_at = old_entry.created_at;
        post_entry(dir.path(), old_entry).unwrap();

        let mut new_entry = BoardEntry::new(
            AuthorKind::Agent,
            "Claude",
            BoardEntryKind::Status,
            "new post",
            None,
            None,
            vec![],
            vec![],
        );
        new_entry.created_at = "2026-04-20T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        new_entry.updated_at = new_entry.created_at;
        post_entry(dir.path(), new_entry).unwrap();

        let since = "2026-04-15T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        let entries = load_entries_since(dir.path(), since).unwrap();

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].body, "new post");
    }

    #[test]
    fn load_entries_since_handles_non_monotonic_segment_timestamps() {
        let dir = tempfile::tempdir().unwrap();

        let mut new_entry = BoardEntry::new(
            AuthorKind::Agent,
            "Claude",
            BoardEntryKind::Status,
            "newer post appended first",
            None,
            None,
            vec![],
            vec![],
        );
        new_entry.created_at = "2026-04-20T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        new_entry.updated_at = new_entry.created_at;
        post_entry(dir.path(), new_entry).unwrap();

        let mut old_entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "older post appended last",
            None,
            None,
            vec![],
            vec![],
        );
        old_entry.created_at = "2026-04-10T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        old_entry.updated_at = old_entry.created_at;
        post_entry(dir.path(), old_entry).unwrap();

        let since = "2026-04-15T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        let entries = load_entries_since(dir.path(), since).unwrap();

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].body, "newer post appended first");
    }

    #[test]
    fn legacy_segment_manifest_backfill_read_path_does_not_rewrite_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let segment_file = initial_segment_file_name();
        let segment_path = coordination_events_segments_dir(dir.path()).join(&segment_file);

        let mut newer_entry = BoardEntry::new(
            AuthorKind::Agent,
            "Claude",
            BoardEntryKind::Status,
            "newer pre-upgrade post",
            None,
            None,
            vec![],
            vec![],
        );
        newer_entry.created_at = "2026-04-20T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        newer_entry.updated_at = newer_entry.created_at;

        let mut older_entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "older pre-upgrade post",
            None,
            None,
            vec![],
            vec![],
        );
        older_entry.created_at = "2026-04-10T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        older_entry.updated_at = older_entry.created_at;

        write_events(
            &segment_path,
            &[
                CoordinationEvent::MessageAppended {
                    entry: newer_entry.clone(),
                },
                CoordinationEvent::MessageAppended { entry: older_entry },
            ],
        );
        let bytes = segment_path.metadata().unwrap().len();
        let legacy_manifest = serde_json::json!({
            "version": EVENT_MANIFEST_VERSION,
            "active_segment": segment_file,
            "segments": [{
                "file": segment_file,
                "entries": 2,
                "bytes": bytes,
                "first_created_at": newer_entry.created_at,
                "last_created_at": "2026-04-10T00:00:00Z".parse::<UtcTimestamp>().unwrap(),
                "first_entry_id": newer_entry.id,
                "last_entry_id": "legacy-old"
            }],
            "updated_at": "2026-04-20T00:00:01Z".parse::<UtcTimestamp>().unwrap()
        });
        std::fs::write(
            coordination_events_manifest_path(dir.path()),
            serde_json::to_vec_pretty(&legacy_manifest).unwrap(),
        )
        .unwrap();

        let since = "2026-04-15T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        let entries = load_entries_since(dir.path(), since).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].body, "newer pre-upgrade post");

        let persisted_manifest: serde_json::Value = serde_json::from_slice(
            &std::fs::read(coordination_events_manifest_path(dir.path())).unwrap(),
        )
        .unwrap();
        assert!(persisted_manifest["segments"][0]
            .get("max_updated_at")
            .is_none());
    }

    #[test]
    fn legacy_segment_manifest_backfills_max_updated_at_before_append() {
        let dir = tempfile::tempdir().unwrap();
        let segment_file = initial_segment_file_name();
        let segment_path = coordination_events_segments_dir(dir.path()).join(&segment_file);

        let mut new_entry = BoardEntry::new(
            AuthorKind::Agent,
            "Claude",
            BoardEntryKind::Status,
            "newer pre-upgrade post",
            None,
            None,
            vec![],
            vec![],
        );
        new_entry.created_at = "2026-04-20T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        new_entry.updated_at = new_entry.created_at;

        let mut old_entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "older pre-upgrade post",
            None,
            None,
            vec![],
            vec![],
        );
        old_entry.created_at = "2026-04-10T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        old_entry.updated_at = old_entry.created_at;

        write_events(
            &segment_path,
            &[
                CoordinationEvent::MessageAppended {
                    entry: new_entry.clone(),
                },
                CoordinationEvent::MessageAppended { entry: old_entry },
            ],
        );
        let bytes = segment_path.metadata().unwrap().len();
        let legacy_manifest = serde_json::json!({
            "version": EVENT_MANIFEST_VERSION,
            "active_segment": segment_file,
            "segments": [{
                "file": segment_file,
                "entries": 2,
                "bytes": bytes,
                "first_created_at": new_entry.created_at,
                "last_created_at": "2026-04-10T00:00:00Z".parse::<UtcTimestamp>().unwrap(),
                "first_entry_id": new_entry.id,
                "last_entry_id": "legacy-old"
            }],
            "updated_at": "2026-04-20T00:00:01Z".parse::<UtcTimestamp>().unwrap()
        });
        std::fs::write(
            coordination_events_manifest_path(dir.path()),
            serde_json::to_vec_pretty(&legacy_manifest).unwrap(),
        )
        .unwrap();

        let mut skewed_append = BoardEntry::new(
            AuthorKind::Agent,
            "Gemini",
            BoardEntryKind::Status,
            "skewed post-upgrade append",
            None,
            None,
            vec![],
            vec![],
        );
        skewed_append.created_at = "2026-04-01T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        skewed_append.updated_at = skewed_append.created_at;
        post_entry(dir.path(), skewed_append).unwrap();

        let since = "2026-04-15T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        let entries = load_entries_since(dir.path(), since).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].body, "newer pre-upgrade post");

        let manifest = load_event_manifest(dir.path()).unwrap();
        assert_eq!(
            manifest.segments[0].max_updated_at,
            Some(entries[0].updated_at)
        );
    }

    #[test]
    fn has_recent_post_by_respects_within_window() {
        let dir = tempfile::tempdir().unwrap();

        let now = UtcTimestamp::now();
        let recent = now - time::Duration::minutes(5);
        let mut entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "recent status",
            None,
            None,
            vec![],
            vec![],
        );
        entry.created_at = recent;
        entry.updated_at = recent;
        post_entry(dir.path(), entry).unwrap();

        assert!(has_recent_post_by(
            dir.path(),
            "Codex",
            &BoardEntryKind::Status,
            time::Duration::minutes(10)
        )
        .unwrap());

        assert!(!has_recent_post_by(
            dir.path(),
            "Codex",
            &BoardEntryKind::Status,
            time::Duration::minutes(1)
        )
        .unwrap());

        assert!(!has_recent_post_by(
            dir.path(),
            "Claude",
            &BoardEntryKind::Status,
            time::Duration::minutes(10)
        )
        .unwrap());

        assert!(!has_recent_post_by(
            dir.path(),
            "Codex",
            &BoardEntryKind::Decision,
            time::Duration::minutes(10)
        )
        .unwrap());
    }

    #[test]
    fn has_recent_post_by_checks_segment_history_beyond_hot_projection() {
        let dir = tempfile::tempdir().unwrap();

        let base = UtcTimestamp::now() - time::Duration::minutes(1);
        let mut events = Vec::with_capacity(HOT_PROJECTION_ENTRY_LIMIT + 1);
        let mut target = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "recent status outside hot projection",
            None,
            None,
            vec![],
            vec![],
        );
        target.created_at = base;
        target.updated_at = base;
        let target_id = target.id.clone();
        events.push(CoordinationEvent::MessageAppended { entry: target });

        for offset in 1..=HOT_PROJECTION_ENTRY_LIMIT {
            let mut entry = BoardEntry::new(
                AuthorKind::Agent,
                "Claude",
                BoardEntryKind::Status,
                format!("filler {offset}"),
                None,
                None,
                vec![],
                vec![],
            );
            entry.created_at = base + time::Duration::seconds(offset as i64);
            entry.updated_at = entry.created_at;
            events.push(CoordinationEvent::MessageAppended { entry });
        }
        write_prompt_board_fixture(&coordination_dir(dir.path()), &events);

        let snapshot = load_snapshot(dir.path()).unwrap();
        assert_eq!(snapshot.board.entries.len(), HOT_PROJECTION_ENTRY_LIMIT);
        assert!(!snapshot
            .board
            .entries
            .iter()
            .any(|entry| entry.id == target_id));

        assert!(has_recent_post_by(
            dir.path(),
            "Codex",
            &BoardEntryKind::Status,
            time::Duration::minutes(10)
        )
        .unwrap());
    }

    #[test]
    fn synthetic_100000_entry_smoke_keeps_hot_paths_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let base = "2026-05-10T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        let coordination_root = coordination_dir(dir.path());
        let segments_dir = coordination_events_segments_dir_from_root(&coordination_root);
        std::fs::create_dir_all(&segments_dir).unwrap();

        fn empty_segment(index: usize) -> EventSegmentMeta {
            EventSegmentMeta {
                file: segment_file_name(index),
                entries: 0,
                bytes: 0,
                first_created_at: None,
                last_created_at: None,
                max_updated_at: None,
                first_entry_id: None,
                last_entry_id: None,
            }
        }

        let mut manifest = EventSegmentManifest {
            version: EVENT_MANIFEST_VERSION,
            active_segment: segment_file_name(1),
            segments: Vec::new(),
            updated_at: UtcTimestamp::now(),
        };
        let mut segment_index = 1;
        let mut current_meta = empty_segment(segment_index);
        let mut current_file = std::io::BufWriter::new(
            std::fs::File::create(segments_dir.join(&current_meta.file)).unwrap(),
        );

        for idx in 0..100_000 {
            let mut entry = BoardEntry::new(
                AuthorKind::Agent,
                if idx % 2 == 0 { "Codex" } else { "Claude" },
                BoardEntryKind::Status,
                format!("synthetic board entry {idx}"),
                None,
                None,
                vec![],
                vec![],
            )
            .with_origin_session_id(format!("sess-{}", idx % 8));
            entry.id = format!("entry-{idx:06}");
            entry.created_at = base + time::Duration::seconds(idx as i64);
            entry.updated_at = entry.created_at;

            let event = CoordinationEvent::MessageAppended { entry };
            let event_bytes = serialized_event_line(&event).unwrap();
            if current_meta.entries > 0
                && current_meta.bytes + event_bytes.len() as u64 > EVENT_SEGMENT_MAX_BYTES
            {
                current_file.flush().unwrap();
                manifest.segments.push(current_meta);
                segment_index += 1;
                current_meta = empty_segment(segment_index);
                current_file = std::io::BufWriter::new(
                    std::fs::File::create(segments_dir.join(&current_meta.file)).unwrap(),
                );
            }
            current_file.write_all(&event_bytes).unwrap();
            update_segment_meta(&mut current_meta, &event, event_bytes.len() as u64);
        }
        current_file.flush().unwrap();
        manifest.active_segment = current_meta.file.clone();
        manifest.segments.push(current_meta);
        manifest.updated_at = UtcTimestamp::now();
        write_event_manifest(&coordination_root, &manifest).unwrap();

        let snapshot = rebuild_snapshot_from_segments(dir.path()).unwrap();
        write_atomic_json(
            &coordination_board_projection_path(dir.path()),
            &snapshot.board,
        )
        .unwrap();

        assert_eq!(snapshot.board.total_entries, 100_000);
        assert_eq!(snapshot.board.entries.len(), HOT_PROJECTION_ENTRY_LIMIT);
        assert!(snapshot.board.has_more_before);
        assert_eq!(
            snapshot.board.oldest_entry_id.as_deref(),
            Some("entry-099500")
        );
        assert_eq!(
            snapshot.board.newest_entry_id.as_deref(),
            Some("entry-099999")
        );

        let loaded = load_snapshot(dir.path()).unwrap();
        assert_eq!(loaded.board.total_entries, 100_000);
        assert_eq!(loaded.board.entries.len(), HOT_PROJECTION_ENTRY_LIMIT);

        let mut appended = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "after 100k",
            None,
            None,
            vec![],
            vec![],
        )
        .with_origin_session_id("sess-after");
        appended.id = "entry-100000".to_string();
        appended.created_at = base + time::Duration::seconds(100_000);
        appended.updated_at = appended.created_at;

        let after = post_entry(dir.path(), appended).unwrap();
        assert_eq!(after.board.total_entries, 100_001);
        assert_eq!(after.board.entries.len(), HOT_PROJECTION_ENTRY_LIMIT);
        assert_eq!(after.board.newest_entry_id.as_deref(), Some("entry-100000"));

        let recent =
            load_entries_since(dir.path(), base + time::Duration::seconds(99_990)).unwrap();
        assert_eq!(recent.len(), 10);
        assert_eq!(recent.first().unwrap().id, "entry-099991");
        assert_eq!(recent.last().unwrap().id, "entry-100000");
        assert!(has_recent_post_by(
            dir.path(),
            "Codex",
            &BoardEntryKind::Status,
            time::Duration::days(365)
        )
        .unwrap());
    }

    #[test]
    fn reminders_sidecar_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let agent_session_id = "sess-test-123";

        let empty = load_reminders_state(dir.path(), agent_session_id).unwrap();
        assert!(empty.last_injected_at.is_none());
        assert!(empty.last_reminded_kind.is_empty());

        let now = UtcTimestamp::now();
        let state = RemindersState {
            last_injected_at: Some(now),
            last_reminded_kind: HashMap::from([("status".to_string(), now)]),
            ..RemindersState::default()
        };
        write_reminders_state(dir.path(), agent_session_id, &state).unwrap();

        let loaded = load_reminders_state(dir.path(), agent_session_id).unwrap();
        assert_eq!(loaded.last_injected_at, Some(now));
        assert_eq!(loaded.last_reminded_kind.get("status").copied(), Some(now));

        let sidecar_path = reminders_dir(dir.path()).join("sess-test-123.json");
        assert!(sidecar_path.exists());
    }

    #[test]
    fn board_entry_has_origin_metadata() {
        let entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "started work",
            None,
            None,
            vec![],
            vec![],
        )
        .with_origin_branch("feature/update-board")
        .with_origin_session_id("sess-a3f2")
        .with_origin_agent_id("agent-codex-001");

        assert_eq!(entry.origin_branch.as_deref(), Some("feature/update-board"));
        assert_eq!(entry.origin_session_id.as_deref(), Some("sess-a3f2"));
        assert_eq!(entry.origin_agent_id.as_deref(), Some("agent-codex-001"));
    }

    #[test]
    fn board_entry_target_owners_default_empty() {
        let entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Status,
            "no targets",
            None,
            None,
            vec![],
            vec![],
        );

        assert!(entry.target_owners.is_empty());
    }

    #[test]
    fn board_entry_with_target_owner_pushes_single_value() {
        let entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Claim,
            "claim",
            None,
            None,
            vec![],
            vec![],
        )
        .with_target_owner("sess-a3f2");
        assert_eq!(entry.target_owners, vec!["sess-a3f2".to_string()]);

        let chained = entry.with_target_owner("feature/foo");
        assert_eq!(
            chained.target_owners,
            vec!["sess-a3f2".to_string(), "feature/foo".to_string()]
        );
    }

    #[test]
    fn board_entry_round_trips_target_owners_with_values() {
        let entry = BoardEntry::new(
            AuthorKind::Agent,
            "Codex",
            BoardEntryKind::Claim,
            "I claim feature/foo",
            None,
            None,
            vec![],
            vec![],
        )
        .with_target_owners(vec!["sess-a3f2".into(), "feature/foo".into()]);

        let json = serde_json::to_string(&entry).unwrap();
        let parsed: BoardEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(
            parsed.target_owners,
            vec!["sess-a3f2".to_string(), "feature/foo".to_string()]
        );
    }

    #[test]
    fn board_entry_deserializes_legacy_without_target_owners() {
        let legacy_json = r#"{
            "id": "00000000-0000-0000-0000-000000000002",
            "author_kind": "agent",
            "author": "Codex",
            "kind": "claim",
            "body": "legacy claim",
            "created_at": "2026-04-14T00:00:00Z",
            "updated_at": "2026-04-14T00:00:00Z"
        }"#;

        let entry: BoardEntry = serde_json::from_str(legacy_json).unwrap();
        assert!(entry.target_owners.is_empty());
    }

    #[test]
    fn board_entry_deserializes_legacy_without_origin_fields() {
        let legacy_json = r#"{
            "id": "00000000-0000-0000-0000-000000000001",
            "author_kind": "agent",
            "author": "Codex",
            "kind": "status",
            "body": "legacy entry",
            "created_at": "2026-04-14T00:00:00Z",
            "updated_at": "2026-04-14T00:00:00Z"
        }"#;

        let entry: BoardEntry = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(entry.origin_branch, None);
        assert_eq!(entry.origin_session_id, None);
        assert_eq!(entry.origin_agent_id, None);
    }

    fn write_legacy_board_post(path: &std::path::Path, entry: &BoardEntry) {
        let parent = path.parent().unwrap();
        std::fs::create_dir_all(parent).unwrap();
        let mut file = std::fs::File::create(path).unwrap();
        serde_json::to_writer(
            &mut file,
            &serde_json::json!({
                "type": "board_post",
                "entry": entry,
            }),
        )
        .unwrap();
        file.write_all(b"\n").unwrap();
    }

    #[test]
    fn board_entry_kind_round_trip() {
        for (kind, value) in [
            (BoardEntryKind::Request, "request"),
            (BoardEntryKind::Status, "status"),
            (BoardEntryKind::Next, "next"),
            (BoardEntryKind::Claim, "claim"),
            (BoardEntryKind::Impact, "impact"),
            (BoardEntryKind::Question, "question"),
            (BoardEntryKind::Blocked, "blocked"),
            (BoardEntryKind::Handoff, "handoff"),
            (BoardEntryKind::Decision, "decision"),
        ] {
            assert_eq!(BoardEntryKind::from_str(value).unwrap(), kind);
            assert_eq!(kind.as_str(), value);
        }
        assert!(BoardEntryKind::from_str("mystery").is_err());
    }

    // ---- Issue #3655: durable blocked-escalation index -------------------

    fn escalation_entry(kind: BoardEntryKind, owner: &str, body: &str) -> BoardEntry {
        BoardEntry::new(
            AuthorKind::Agent,
            "Claude Code",
            kind,
            body,
            None,
            None,
            vec![],
            vec![owner.to_string()],
        )
    }

    #[test]
    fn posting_a_blocked_entry_opens_a_persisted_escalation() {
        let dir = tempfile::tempdir().unwrap();
        let blocked = escalation_entry(BoardEntryKind::Blocked, "2338", "事象: 実行不能");
        post_entry(dir.path(), blocked.clone()).unwrap();

        assert!(
            coordination_escalations_path(dir.path()).exists(),
            "the escalation index must be written next to the board projection"
        );
        let open = load_open_escalations(dir.path()).unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].entry_id, blocked.id);
        assert_eq!(open[0].body, "事象: 実行不能");
        assert_eq!(
            load_escalation_store(dir.path())
                .unwrap()
                .open_owner_issue_numbers(),
            vec![2338]
        );
    }

    #[test]
    fn an_explicit_resolution_post_closes_the_persisted_escalation() {
        let dir = tempfile::tempdir().unwrap();
        let blocked = escalation_entry(BoardEntryKind::Blocked, "2338", "事象: 実行不能");
        let blocked_id = blocked.id.clone();
        post_entry(dir.path(), blocked).unwrap();

        let mut resolution = escalation_entry(
            BoardEntryKind::Decision,
            "2338",
            "fresh launch を手配しました",
        );
        resolution.resolves_entry_ids = vec![blocked_id.clone()];
        post_entry(dir.path(), resolution).unwrap();

        assert!(load_open_escalations(dir.path()).unwrap().is_empty());
        assert_eq!(
            load_open_escalations_for_owner(dir.path(), "2338")
                .unwrap()
                .len(),
            0
        );
    }

    #[test]
    fn a_routine_status_post_leaves_the_escalation_standing() {
        let dir = tempfile::tempdir().unwrap();
        post_entry(
            dir.path(),
            escalation_entry(BoardEntryKind::Blocked, "2338", "事象: 実行不能"),
        )
        .unwrap();
        post_entry(
            dir.path(),
            escalation_entry(
                BoardEntryKind::Status,
                "2338",
                "Claude Code is ready for the next instruction on Issue #2338",
            ),
        )
        .unwrap();

        assert_eq!(
            load_open_escalations_for_owner(dir.path(), "2338")
                .unwrap()
                .len(),
            1,
            "the Stop-gate status post must never retire an unblock request"
        );
    }

    #[test]
    fn the_escalation_survives_scrolling_out_of_the_hot_projection() {
        // The production failure this index exists for: on a busy board the
        // blocked post leaves the 500-entry projection within hours, and every
        // reader that derives "who is blocked" from the timeline goes blind.
        let dir = tempfile::tempdir().unwrap();
        let initial = post_entry(
            dir.path(),
            escalation_entry(BoardEntryKind::Blocked, "2338", "事象: 実行不能"),
        )
        .unwrap();
        let mut events: Vec<_> = initial
            .board
            .entries
            .into_iter()
            .map(|entry| CoordinationEvent::MessageAppended { entry })
            .collect();
        for idx in 0..(HOT_PROJECTION_ENTRY_LIMIT - 1) {
            events.push(CoordinationEvent::MessageAppended {
                entry: escalation_entry(BoardEntryKind::Status, "2338", &format!("noise {idx}")),
            });
        }
        write_prompt_board_fixture(&coordination_dir(dir.path()), &events);
        load_snapshot(dir.path()).unwrap();
        let projection: BoardProjection =
            load_json_or_default(&coordination_board_projection_path(dir.path())).unwrap();
        assert_eq!(
            projection.entries.len(),
            HOT_PROJECTION_ENTRY_LIMIT,
            "the final status append must start with a full hot projection"
        );
        assert!(
            projection
                .entries
                .iter()
                .any(|entry| entry.kind == BoardEntryKind::Blocked),
            "the real status append must evict the blocked post"
        );
        for idx in (HOT_PROJECTION_ENTRY_LIMIT - 1)..(HOT_PROJECTION_ENTRY_LIMIT + 5) {
            post_entry(
                dir.path(),
                escalation_entry(BoardEntryKind::Status, "2338", &format!("noise {idx}")),
            )
            .unwrap();
        }

        let snapshot = load_snapshot(dir.path()).unwrap();
        assert!(
            !snapshot
                .board
                .entries
                .iter()
                .any(|entry| entry.kind == BoardEntryKind::Blocked),
            "the blocked post must have scrolled out for this test to mean anything"
        );
        assert_eq!(
            load_open_escalations_for_owner(dir.path(), "2338")
                .unwrap()
                .len(),
            1,
            "the index must answer independently of the hot projection window"
        );
    }

    #[test]
    fn an_explicit_resolution_closes_an_escalation_that_has_left_the_hot_projection() {
        // Issue #3690: the PM's only handle is params.resolves with the
        // durable index id. Once the blocked post has scrolled out of the
        // 500-entry Board window, that handle must still close the row.
        let dir = tempfile::tempdir().unwrap();
        let blocked = escalation_entry(BoardEntryKind::Blocked, "2338", "事象: 実行不能");
        let blocked_id = blocked.id.clone();
        let initial = post_entry(dir.path(), blocked).unwrap();
        let mut events: Vec<_> = initial
            .board
            .entries
            .into_iter()
            .map(|entry| CoordinationEvent::MessageAppended { entry })
            .collect();
        for idx in 0..(HOT_PROJECTION_ENTRY_LIMIT - 1) {
            events.push(CoordinationEvent::MessageAppended {
                entry: escalation_entry(BoardEntryKind::Status, "2338", &format!("noise {idx}")),
            });
        }
        write_prompt_board_fixture(&coordination_dir(dir.path()), &events);
        load_snapshot(dir.path()).unwrap();
        let projection: BoardProjection =
            load_json_or_default(&coordination_board_projection_path(dir.path())).unwrap();
        assert_eq!(
            projection.entries.len(),
            HOT_PROJECTION_ENTRY_LIMIT,
            "the final status append must start with a full hot projection"
        );
        assert!(
            projection
                .entries
                .iter()
                .any(|entry| entry.kind == BoardEntryKind::Blocked),
            "the real status append must evict the blocked post"
        );
        for idx in (HOT_PROJECTION_ENTRY_LIMIT - 1)..(HOT_PROJECTION_ENTRY_LIMIT + 5) {
            post_entry(
                dir.path(),
                escalation_entry(BoardEntryKind::Status, "2338", &format!("noise {idx}")),
            )
            .unwrap();
        }

        let snapshot = load_snapshot(dir.path()).unwrap();
        assert!(
            !snapshot
                .board
                .entries
                .iter()
                .any(|entry| entry.id == blocked_id),
            "the blocked post must have scrolled out for this test to mean anything"
        );

        let mut resolution = escalation_entry(
            BoardEntryKind::Decision,
            "2338",
            "fresh launch を手配しました",
        );
        let resolution_id = resolution.id.clone();
        resolution.resolves_entry_ids = vec![blocked_id.clone()];
        post_entry(dir.path(), resolution).unwrap();

        let store = load_escalation_store(dir.path()).unwrap();
        let closed = store
            .escalations
            .iter()
            .find(|escalation| escalation.entry_id == blocked_id)
            .expect("the durable index must still carry the overflowed row");
        assert!(
            closed.resolved_at.is_some(),
            "params.resolves must stamp resolved_at even after the Board window has moved on"
        );
        assert_eq!(
            closed.resolved_by_entry_id.as_deref(),
            Some(resolution_id.as_str())
        );
        assert!(load_open_escalations(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn a_resolution_recovers_an_escalation_dropped_by_a_hot_window_rebuild() {
        // Issue #3690 production shape: BoardEscalationStore::from_entries on
        // the hot projection drops overflowed blocked posts from the in-memory
        // index. apply_entry then no-ops, the persisted file is left unchanged,
        // and the wake prompt keeps quoting the open row. Recreate that index
        // state and require the next params.resolves to fold the historical
        // blocked post back in and close it.
        let dir = tempfile::tempdir().unwrap();
        let blocked = escalation_entry(BoardEntryKind::Blocked, "2338", "事象: 実行不能");
        let blocked_id = blocked.id.clone();
        post_entry(dir.path(), blocked).unwrap();

        write_atomic_json(
            &coordination_escalations_path(dir.path()),
            &BoardEscalationStore::default(),
        )
        .unwrap();
        assert!(
            load_open_escalations(dir.path()).unwrap().is_empty(),
            "the fixture is the index after a hot-window rebuild, which no longer has the row"
        );

        let mut resolution = escalation_entry(
            BoardEntryKind::Decision,
            "2338",
            "fresh launch を手配しました",
        );
        let resolution_id = resolution.id.clone();
        resolution.resolves_entry_ids = vec![blocked_id.clone()];
        post_entry(dir.path(), resolution).unwrap();

        let store = load_escalation_store(dir.path()).unwrap();
        let closed = store
            .escalations
            .iter()
            .find(|escalation| escalation.entry_id == blocked_id)
            .expect("resolving must recover the historical blocked post into the index");
        assert!(closed.resolved_at.is_some());
        assert_eq!(
            closed.resolved_by_entry_id.as_deref(),
            Some(resolution_id.as_str())
        );
        assert!(load_open_escalations(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn a_lost_escalation_index_is_rebuilt_from_the_event_log() {
        let dir = tempfile::tempdir().unwrap();
        post_entry(
            dir.path(),
            escalation_entry(BoardEntryKind::Blocked, "2338", "事象: 実行不能"),
        )
        .unwrap();
        std::fs::remove_file(coordination_escalations_path(dir.path())).unwrap();

        let open = load_open_escalations(dir.path()).unwrap();
        assert_eq!(open.len(), 1, "a derived file must self-heal from history");
        assert!(
            coordination_escalations_path(dir.path()).exists(),
            "the rebuild must persist so the next read is cheap"
        );
    }

    #[test]
    fn a_corrupt_escalation_index_is_rebuilt_rather_than_reported() {
        let dir = tempfile::tempdir().unwrap();
        post_entry(
            dir.path(),
            escalation_entry(BoardEntryKind::Blocked, "2338", "事象: 実行不能"),
        )
        .unwrap();
        std::fs::write(coordination_escalations_path(dir.path()), "{ not json").unwrap();

        let open = load_open_escalations(dir.path()).unwrap();
        assert_eq!(open.len(), 1);
    }

    #[test]
    fn an_index_written_before_this_feature_is_backfilled_on_first_post() {
        let dir = tempfile::tempdir().unwrap();
        // Simulate an existing repository: board history exists, no index does.
        post_entry(
            dir.path(),
            escalation_entry(BoardEntryKind::Blocked, "2338", "事象: 実行不能"),
        )
        .unwrap();
        std::fs::remove_file(coordination_escalations_path(dir.path())).unwrap();

        post_entry(
            dir.path(),
            escalation_entry(BoardEntryKind::Status, "2338", "unrelated"),
        )
        .unwrap();

        assert_eq!(
            load_open_escalations(dir.path()).unwrap().len(),
            1,
            "backfilling must replay history instead of starting from the new entry"
        );
    }

    #[test]
    fn resolves_entry_ids_round_trip_through_the_event_log() {
        let dir = tempfile::tempdir().unwrap();
        let mut entry = escalation_entry(BoardEntryKind::Decision, "2338", "解消しました");
        entry.resolves_entry_ids = vec!["some-entry-id".to_string()];
        post_entry(dir.path(), entry).unwrap();

        let snapshot = rebuild_snapshot_from_segments(dir.path()).unwrap();
        assert_eq!(
            snapshot.board.entries[0].resolves_entry_ids,
            vec!["some-entry-id".to_string()]
        );
    }

    #[test]
    fn the_index_forgets_old_resolved_rows_but_never_an_open_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut stale = escalation_entry(BoardEntryKind::Blocked, "2338", "事象: 古い blocker");
        stale.created_at = UtcTimestamp::now() - time::Duration::days(120);
        stale.updated_at = stale.created_at;
        let stale_id = stale.id.clone();
        post_entry(dir.path(), stale).unwrap();

        let mut resolution = escalation_entry(BoardEntryKind::Decision, "2338", "解消済み");
        resolution.created_at = UtcTimestamp::now() - time::Duration::days(119);
        resolution.updated_at = resolution.created_at;
        resolution.resolves_entry_ids = vec![stale_id.clone()];
        post_entry(dir.path(), resolution).unwrap();

        let mut fresh = escalation_entry(BoardEntryKind::Blocked, "3645", "事象: 未解決");
        fresh.created_at = UtcTimestamp::now() - time::Duration::days(200);
        fresh.updated_at = fresh.created_at;
        post_entry(dir.path(), fresh).unwrap();

        let store = load_escalation_store(dir.path()).unwrap();
        assert!(
            !store
                .escalations
                .iter()
                .any(|escalation| escalation.entry_id == stale_id),
            "a long-closed escalation must not accumulate forever"
        );
        assert_eq!(
            store.open_owner_issue_numbers(),
            vec![3645],
            "an unanswered request survives pruning at any age"
        );
    }

    #[test]
    fn a_legacy_entry_without_the_field_still_deserializes() {
        let entry: BoardEntry = serde_json::from_value(serde_json::json!({
            "id": "legacy",
            "author_kind": "agent",
            "author": "Codex",
            "kind": "blocked",
            "body": "legacy body",
            "created_at": "2026-04-14T00:00:00Z",
            "updated_at": "2026-04-14T00:00:00Z",
        }))
        .unwrap();
        assert!(entry.resolves_entry_ids.is_empty());
    }

    // --- SPEC-1974 Phase 14R: worktree origin + deterministic identity ------

    /// A post that carries a caller-supplied durable identity, the way a
    /// recovery intent replays one.
    fn identified_entry(id: &str, body: &str) -> BoardEntry {
        let mut entry = BoardEntry::new(
            AuthorKind::Agent,
            "Claude Code",
            BoardEntryKind::Status,
            body,
            None,
            None,
            Vec::new(),
            Vec::new(),
        );
        entry.id = id.to_string();
        entry
    }

    #[test]
    fn a_board_entry_carries_its_worktree_origin_and_recovery_identity() {
        // FR-063: origin metadata is additive and survives the event log.
        let entry = identified_entry("intent-1", "body")
            .with_origin_worktree_form(BoardOriginWorktreeForm::Ephemeral)
            .with_origin_recovery_id("recovery-7");

        let roundtripped: BoardEntry =
            serde_json::from_str(&serde_json::to_string(&entry).unwrap()).unwrap();

        assert_eq!(
            roundtripped.origin_worktree_form,
            Some(BoardOriginWorktreeForm::Ephemeral)
        );
        assert_eq!(
            roundtripped.origin_recovery_id.as_deref(),
            Some("recovery-7")
        );
    }

    #[test]
    fn worktree_origin_speaks_the_worktree_form_vocabulary_not_a_lane() {
        // FR-063 with Issue #3384's vocabulary: the wire values name a worktree
        // form. `intake` was a behavioural lane and is not a form, so it must
        // not resolve back into the domain.
        assert_eq!(
            serde_json::to_value(BoardOriginWorktreeForm::Ephemeral).unwrap(),
            serde_json::json!("ephemeral")
        );
        assert_eq!(
            serde_json::to_value(BoardOriginWorktreeForm::BranchBacked).unwrap(),
            serde_json::json!("branch-backed")
        );
        assert_eq!(
            serde_json::to_value(BoardOriginWorktreeForm::Unknown).unwrap(),
            serde_json::json!("unknown")
        );
        assert!(
            serde_json::from_value::<BoardOriginWorktreeForm>(serde_json::json!("intake")).is_err(),
            "a behavioural lane must not deserialize as a worktree form"
        );
    }

    #[test]
    fn a_legacy_entry_without_origin_metadata_does_not_gain_the_new_keys() {
        // FR-063 additive compatibility: entries written before this contract
        // load unchanged, and rewriting them does not invent the new fields.
        let legacy = serde_json::json!({
            "id": "legacy",
            "author_kind": "agent",
            "author": "Codex",
            "kind": "status",
            "body": "legacy body",
            "created_at": "2026-04-14T00:00:00Z",
            "updated_at": "2026-04-14T00:00:00Z",
            "origin_branch": "work/issue-1",
        });

        let entry: BoardEntry = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(entry.origin_worktree_form, None);
        assert_eq!(entry.origin_recovery_id, None);

        let rewritten = serde_json::to_value(&entry).unwrap();
        assert!(rewritten.get("origin_worktree_form").is_none());
        assert!(rewritten.get("origin_recovery_id").is_none());
        assert_eq!(rewritten["origin_branch"], legacy["origin_branch"]);
    }

    #[test]
    fn a_deterministic_identity_materializes_exactly_once_across_retries() {
        // FR-064: the response to the first append can be lost, so the retry
        // has to be a no-op rather than a second post.
        let dir = tempfile::tempdir().unwrap();

        let first =
            post_entry_deterministic(dir.path(), identified_entry("intent-1", "the post")).unwrap();
        assert!(matches!(first, BoardDeterministicOutcome::Appended(_)));

        let retry =
            post_entry_deterministic(dir.path(), identified_entry("intent-1", "the post")).unwrap();
        assert!(matches!(
            retry,
            BoardDeterministicOutcome::AlreadyMaterialized { .. }
        ));

        let entries = load_snapshot(dir.path()).unwrap().board.entries;
        assert_eq!(entries.len(), 1, "a retry must not append a second time");
    }

    #[test]
    fn a_replayed_intent_matches_even_though_its_timestamps_are_regenerated() {
        // FR-065 replay: a crash-restarted retry rebuilds the entry, so it can
        // never reproduce the original `created_at`. Identity is the caller's
        // id plus the authored payload, not the moment of construction.
        let dir = tempfile::tempdir().unwrap();
        post_entry_deterministic(dir.path(), identified_entry("intent-2", "same intent")).unwrap();

        let mut replay = identified_entry("intent-2", "same intent");
        replay.created_at = "2030-01-01T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        replay.updated_at = replay.created_at;

        let outcome = post_entry_deterministic(dir.path(), replay).unwrap();
        assert!(matches!(
            outcome,
            BoardDeterministicOutcome::AlreadyMaterialized { .. }
        ));
        assert_eq!(load_snapshot(dir.path()).unwrap().board.entries.len(), 1);
    }

    #[test]
    fn reusing_a_deterministic_identity_for_a_different_payload_conflicts() {
        // FR-064: the same id with different content is a different post. It is
        // refused as a conflict and the Board is left exactly as it was.
        let dir = tempfile::tempdir().unwrap();
        post_entry_deterministic(dir.path(), identified_entry("intent-3", "original")).unwrap();

        let outcome =
            post_entry_deterministic(dir.path(), identified_entry("intent-3", "rewritten"))
                .unwrap();
        assert!(matches!(
            outcome,
            BoardDeterministicOutcome::Conflicted { .. }
        ));

        let entries = load_snapshot(dir.path()).unwrap().board.entries;
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].body, "original",
            "a conflicting retry must not overwrite the materialized post"
        );
    }

    #[test]
    fn a_deterministic_append_without_a_caller_identity_is_refused() {
        // FR-064: without a caller-supplied id there is nothing to be
        // idempotent about, so the append fails closed instead of inventing one.
        let dir = tempfile::tempdir().unwrap();
        let outcome = post_entry_deterministic(dir.path(), identified_entry("   ", "body"));

        assert!(outcome.is_err());
        assert!(load_snapshot(dir.path()).unwrap().board.entries.is_empty());
    }

    #[test]
    fn the_local_provider_declares_and_honors_deterministic_identity() {
        // FR-069: the filesystem provider can preserve a caller-supplied id, so
        // it declares the capability and the retry is idempotent through it.
        let provider = LocalProvider;
        let dir = tempfile::tempdir().unwrap();
        assert!(provider.supports_deterministic_identity());

        provider
            .post_entry_deterministic(dir.path(), identified_entry("intent-4", "body"))
            .unwrap();
        let retry = provider
            .post_entry_deterministic(dir.path(), identified_entry("intent-4", "body"))
            .unwrap();

        assert!(matches!(
            retry,
            BoardDeterministicOutcome::AlreadyMaterialized { .. }
        ));
        assert_eq!(load_snapshot(dir.path()).unwrap().board.entries.len(), 1);
    }

    #[test]
    fn a_provider_that_cannot_preserve_identity_fails_closed() {
        // FR-069: the trait default refuses. Appending anyway would either
        // duplicate the post on the next retry or report an acknowledgement the
        // provider never made, and falling back to the local log would fake a
        // delivery that never reached the remote Board.
        struct IdentityBlindProvider;

        impl BoardProvider for IdentityBlindProvider {
            fn post_entry(
                &self,
                worktree_root: &Path,
                entry: BoardEntry,
            ) -> Result<CoordinationSnapshot> {
                LocalProvider.post_entry(worktree_root, entry)
            }
            fn load_snapshot(&self, worktree_root: &Path) -> Result<CoordinationSnapshot> {
                LocalProvider.load_snapshot(worktree_root)
            }
            fn load_snapshot_for_scope(
                &self,
                worktree_root: &Path,
                scope: &BoardAudienceScope,
            ) -> Result<CoordinationSnapshot> {
                LocalProvider.load_snapshot_for_scope(worktree_root, scope)
            }
            fn load_entries_since(
                &self,
                worktree_root: &Path,
                since: UtcTimestamp,
            ) -> Result<Vec<BoardEntry>> {
                LocalProvider.load_entries_since(worktree_root, since)
            }
            fn load_entries_since_for_scope(
                &self,
                worktree_root: &Path,
                since: UtcTimestamp,
                scope: &BoardAudienceScope,
            ) -> Result<Vec<BoardEntry>> {
                LocalProvider.load_entries_since_for_scope(worktree_root, since, scope)
            }
            fn has_recent_post_by(
                &self,
                worktree_root: &Path,
                author: &str,
                kind: &BoardEntryKind,
                within: time::Duration,
            ) -> Result<bool> {
                LocalProvider.has_recent_post_by(worktree_root, author, kind, within)
            }
            fn board_entry_exists(&self, worktree_root: &Path, entry_id: &str) -> Result<bool> {
                LocalProvider.board_entry_exists(worktree_root, entry_id)
            }
            fn load_entries_before(
                &self,
                worktree_root: &Path,
                before_entry_id: Option<&str>,
                limit: usize,
            ) -> Result<BoardHistoryPage> {
                LocalProvider.load_entries_before(worktree_root, before_entry_id, limit)
            }
            fn load_entries_before_for_scope(
                &self,
                worktree_root: &Path,
                before_entry_id: Option<&str>,
                limit: usize,
                scope: &BoardAudienceScope,
            ) -> Result<BoardHistoryPage> {
                LocalProvider.load_entries_before_for_scope(
                    worktree_root,
                    before_entry_id,
                    limit,
                    scope,
                )
            }
        }

        let provider = IdentityBlindProvider;
        let dir = tempfile::tempdir().unwrap();
        assert!(!provider.supports_deterministic_identity());

        let refusal =
            provider.post_entry_deterministic(dir.path(), identified_entry("intent-5", "body"));

        assert!(refusal.is_err());
        assert!(
            provider
                .load_snapshot(dir.path())
                .unwrap()
                .board
                .entries
                .is_empty(),
            "a refused deterministic append must not leave a local fallback post"
        );
    }
}
