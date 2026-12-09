use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
};

use gwt_core::paths::gwt_cache_dir;
use gwt_github::{Cache, CacheEntry, IssueState, IssueSummary, SectionName};
use serde::{Deserialize, Serialize};

use crate::{
    board_remote::markdown::{render_markdown_html, MarkdownHtmlProfile},
    has_gwt_spec_label,
    issue_cache::{
        issue_cache_root_for_repo_path, issue_cache_root_for_repo_path_or_detached,
        sync_issue_cache_from_remote_if_stale_with_fingerprint,
        sync_issue_cache_from_remote_with_fingerprint, ISSUE_CACHE_TTL,
    },
    issue_monitor::MonitorInboxState,
};

const KNOWLEDGE_SEARCH_RESULT_LIMIT: usize = 50;

/// Canonical SPEC phase labels in lifecycle order.
///
/// `phase/<value>` labels matching one of these values map to the canonical
/// phase. Any other `phase/*` label is reported as unknown/legacy via
/// [`ExtractedPhase::has_unknown_phase`] and not promoted to a column.
pub const KNOWLEDGE_PHASE_LABELS: &[&str] =
    &["draft", "planning", "implementation", "review", "done"];

/// Result of [`extract_phase`]: the canonical phase (if any), whether any
/// unknown `phase/*` label is present, and whether the entry is a SPEC
/// (`gwt-spec` label).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExtractedPhase {
    pub phase: Option<String>,
    pub has_unknown_phase: bool,
    pub is_spec: bool,
}

/// Extract the canonical phase from an Issue's labels, plus auxiliary flags
/// used by Kanban grouping.
///
/// - `phase` is `Some("<canonical>")` when exactly one of `phase/draft`,
///   `phase/planning`, `phase/implementation`, `phase/review`, `phase/done`
///   appears. The first canonical match wins; further canonical or legacy
///   `phase/*` labels also raise `has_unknown_phase` so the UI can surface a
///   warning for malformed input.
/// - `has_unknown_phase` is `true` when any `phase/*` label outside the
///   canonical set is present, OR when more than one canonical phase label
///   is present.
/// - `is_spec` mirrors the `gwt-spec` label.
pub fn extract_phase(labels: &[String]) -> ExtractedPhase {
    let mut phase: Option<String> = None;
    let mut has_unknown_phase = false;
    let mut is_spec = false;

    for label in labels {
        if has_gwt_spec_label(std::slice::from_ref(label)) {
            is_spec = true;
            continue;
        }
        let Some(rest) = label.strip_prefix("phase/") else {
            continue;
        };
        if KNOWLEDGE_PHASE_LABELS.contains(&rest) {
            if phase.is_none() {
                phase = Some(rest.to_string());
            } else {
                has_unknown_phase = true;
            }
        } else {
            has_unknown_phase = true;
        }
    }

    ExtractedPhase {
        phase,
        has_unknown_phase,
        is_spec,
    }
}

/// SPEC-3885 FR-018: derive the owning SPEC of an Issue from the first
/// reference inside its `## Related SPECs` section.
///
/// The section is located case-insensitively at any Markdown heading level and
/// ends at the next heading of the same or a higher rank. Inside it, the first
/// reference in `SPEC-N`, `SPEC #N` or `#N` form wins (`Owner: SPEC #N` matches
/// through the `SPEC #N` form), so an explicit `None` — or any section without a
/// reference — yields `None`.
pub fn parent_spec_from_body(body: &str) -> Option<u64> {
    let mut section_level: Option<usize> = None;

    for line in body.lines() {
        let trimmed = line.trim();
        let heading_level = markdown_heading_level(trimmed);

        match (section_level, heading_level) {
            (None, Some((level, text))) if text.eq_ignore_ascii_case("Related SPECs") => {
                section_level = Some(level);
            }
            (None, _) => {}
            (Some(level), Some((next_level, _))) if next_level <= level => break,
            (Some(_), _) => {
                if let Some(number) = first_spec_reference(trimmed) {
                    return Some(number);
                }
            }
        }
    }

    None
}

/// Split a trimmed Markdown line into its ATX heading level and heading text.
fn markdown_heading_level(line: &str) -> Option<(usize, &str)> {
    let hashes = line.chars().take_while(|ch| *ch == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &line[hashes..];
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    Some((hashes, rest.trim()))
}

/// First `SPEC-N` / `SPEC #N` / `#N` reference in a single line, scanned left to
/// right so the earliest reference wins regardless of its form.
fn first_spec_reference(line: &str) -> Option<u64> {
    line.char_indices()
        .find_map(|(start, _)| spec_reference_at(&line[start..]))
}

/// Parse a reference anchored at the start of `rest`, or `None` when it does not
/// begin with one.
fn spec_reference_at(rest: &str) -> Option<u64> {
    // A bare number is not a reference: it needs the `SPEC` keyword, the `#`
    // sigil, or both.
    let mut anchored = false;
    let mut tail = rest;
    if rest
        .get(..4)
        .is_some_and(|head| head.eq_ignore_ascii_case("spec"))
    {
        anchored = true;
        tail = &rest[4..];
        tail = tail
            .strip_prefix('-')
            .unwrap_or_else(|| tail.trim_start_matches(' '));
    }
    if let Some(after_sigil) = tail.strip_prefix('#') {
        anchored = true;
        tail = after_sigil;
    }
    if !anchored {
        return None;
    }
    let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KnowledgeKind {
    Issue,
    Spec,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeListItem {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub meta: String,
    pub labels: Vec<String>,
    pub linked_branch_count: usize,
    #[serde(default)]
    pub related_work_count: usize,
    #[serde(default)]
    pub related_session_count: usize,
    pub match_score: Option<u8>,
    /// Canonical phase value (`"draft"`, `"planning"`, `"implementation"`,
    /// `"review"`, `"done"`) when a `phase/*` label is present, otherwise
    /// `None`. Used by the Kanban view for column grouping.
    #[serde(default)]
    pub phase: Option<String>,
    /// `true` when an unknown / legacy `phase/*` label is present (or when
    /// more than one canonical phase label is set). The UI shows a warning
    /// indicator for these entries.
    #[serde(default)]
    pub has_unknown_phase: bool,
    /// `true` when the entry carries the `gwt-spec` label. Plain Issues are
    /// always grouped into the Backlog column and are not draggable.
    #[serde(default)]
    pub is_spec: bool,
    /// Issue #7729 AC-1: whether the Monitor's per-Issue autonomy opt-in holds
    /// for this entry, decided by [`crate::issue_monitor::labels_opt_into_autonomy`].
    #[serde(default)]
    pub autonomous_target: bool,
    /// The label that carries the opt-in, for the screen to name as a note.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub autonomous_target_label: String,
    /// SPEC-3885 FR-018: owning SPEC number derived from the body's
    /// `## Related SPECs` section, so the Issue list can nest a child row under
    /// its parent SPEC row. `None` when the body declares no owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_spec: Option<u64>,
    /// Issues lifecycle state projected onto this cached Issue row.
    /// `None` means no monitor snapshot was joined to the row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor_state: Option<MonitorInboxState>,
    /// One-based position in Issues queue, when queued.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_position: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_by: Option<String>,
    /// Human-readable reason for a non-terminal monitor exclusion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusion_reason: Option<String>,
    /// SPEC-3671 FR-012: identity of the Works the backend already correlated to
    /// this row (the same correlation that produces `related_work_count`). The
    /// Issue surface joins these against the `active_work_projection` it already
    /// receives, so Work lifecycle / attention / PR state reach the Issue row
    /// without a second derivation or a new data path.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related_work_refs: Vec<KnowledgeWorkRefView>,
}

/// SPEC-3671 FR-012: the join key between a cached Issue row and the active Work
/// projection. Identity only — every display field stays owned by the projection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeWorkRefView {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeRelatedSessionView {
    pub agent_session_id: String,
    pub started_at: String,
    pub is_active: bool,
    #[serde(default)]
    pub resumable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeRelatedAgentView {
    pub session_id: String,
    pub agent_id: Option<String>,
    pub display_name: Option<String>,
    pub updated_at: String,
    #[serde(default)]
    pub sessions: Vec<KnowledgeRelatedSessionView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeRelatedWorkView {
    pub id: String,
    pub title: String,
    pub status_category: String,
    pub branch: Option<String>,
    pub worktree_path: Option<String>,
    pub updated_at: String,
    #[serde(default)]
    pub agents: Vec<KnowledgeRelatedAgentView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeDetailSection {
    pub title: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_html: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeDetailView {
    pub number: Option<u64>,
    pub title: String,
    pub subtitle: String,
    pub state: String,
    pub labels: Vec<String>,
    pub sections: Vec<KnowledgeDetailSection>,
    pub launch_issue_number: Option<u64>,
    #[serde(default)]
    pub related_works: Vec<KnowledgeRelatedWorkView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subtasks: Vec<IssueSubtask>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeBridgeView {
    pub kind: KnowledgeKind,
    pub entries: Vec<KnowledgeListItem>,
    pub selected_number: Option<u64>,
    pub empty_message: Option<String>,
    pub refresh_enabled: bool,
    /// Issue/SPEC lists defer detail generation until an explicit selection.
    pub detail: Option<KnowledgeDetailView>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SemanticSearchHit {
    pub number: u64,
    pub distance: Option<f64>,
}

/// Optional semantic retry directive attached to a search completion
/// (SPEC #3170 FR-098, knowledge-bridge-interactive-recovery contract v1).
/// Carries only the typed code, the retryable flag, and a bounded delay —
/// never a diagnostic message, path, or runner payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeSemanticRetry {
    pub error_code: String,
    pub retryable: bool,
    pub retry_after_ms: u64,
}

/// Search completion for the Knowledge Bridge (SPEC #3170 FR-098): the view
/// always carries usable cache/local rows; `semantic_retry` is present only
/// for typed transient semantic failures.
#[derive(Debug, Clone, PartialEq)]
pub struct KnowledgeSearchOutcome {
    pub view: KnowledgeBridgeView,
    pub semantic_retry: Option<KnowledgeSemanticRetry>,
}

/// Private typed semantic failure used by the production Project Index
/// adapter (SPEC #3170 FR-097/FR-100). Public semantic clients retain their
/// legacy `String` error contract and are adapted to non-retryable failures.
#[derive(Debug, Clone, PartialEq)]
enum SemanticSearchFailure {
    /// Typed transient outcome (`INDEX_NOT_READY` / `SEARCH_UNAVAILABLE`):
    /// the completion carries a retry directive.
    Transient {
        error_code: String,
        retry_after_ms: u64,
        reason: String,
    },
    /// Non-retryable (`SEARCH_FAILED`) or legacy untyped failure: silent
    /// degradation without a retry directive.
    Fatal { reason: String },
}

/// Source-compatible public extension seam. A legacy/untyped error is never
/// retryable because only the canonical Project Index boundary can vouch for
/// the typed transient taxonomy.
///
/// ```
/// use std::path::Path;
/// use gwt::knowledge_bridge::{
///     KnowledgeKind, SemanticSearchClient, SemanticSearchHit,
/// };
///
/// struct LegacyClient;
///
/// impl SemanticSearchClient for LegacyClient {
///     fn search(
///         &self,
///         _repo_path: &Path,
///         _kind: KnowledgeKind,
///         _query: &str,
///         _limit: usize,
///     ) -> Result<Vec<SemanticSearchHit>, String> {
///         Ok(Vec::new())
///     }
/// }
/// ```
pub trait SemanticSearchClient {
    fn search(
        &self,
        repo_path: &Path,
        kind: KnowledgeKind,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SemanticSearchHit>, String>;
}

trait TypedSemanticSearchClient {
    fn search(
        &self,
        repo_path: &Path,
        kind: KnowledgeKind,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SemanticSearchHit>, SemanticSearchFailure>;
}

#[cfg(test)]
struct LegacyClientAdapter<'a, C: ?Sized>(&'a C);

#[cfg(test)]
impl<C: SemanticSearchClient + ?Sized> TypedSemanticSearchClient for LegacyClientAdapter<'_, C> {
    fn search(
        &self,
        repo_path: &Path,
        kind: KnowledgeKind,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SemanticSearchHit>, SemanticSearchFailure> {
        self.0
            .search(repo_path, kind, query, limit)
            .map_err(|reason| SemanticSearchFailure::Fatal { reason })
    }
}

/// Production semantic client (SPEC #3170 FR-096): consumes the canonical
/// Project Index batch-search boundary in semantic mode with blocking
/// automatic build disabled. The legacy `search-issues` / `search-specs`
/// runner actions remain available to other callers but are not used here.
#[derive(Debug, Default)]
struct CanonicalSemanticSearchClient;

trait CanonicalProjectIndexSearchRunner {
    fn search(
        &self,
        repo_path: &Path,
        query: &str,
        scopes: &[crate::protocol::IndexSearchScope],
        match_mode: crate::protocol::IndexSearchMatchMode,
        auto_build: bool,
    ) -> Result<
        crate::index_search::ProjectIndexSearchOutcome,
        crate::index_search::IndexSearchAttemptError,
    >;
}

#[derive(Debug, Default)]
struct ProductionProjectIndexSearchRunner;

impl CanonicalProjectIndexSearchRunner for ProductionProjectIndexSearchRunner {
    fn search(
        &self,
        repo_path: &Path,
        query: &str,
        scopes: &[crate::protocol::IndexSearchScope],
        match_mode: crate::protocol::IndexSearchMatchMode,
        auto_build: bool,
    ) -> Result<
        crate::index_search::ProjectIndexSearchOutcome,
        crate::index_search::IndexSearchAttemptError,
    > {
        crate::index_search::search_project_index_attempt(
            repo_path, query, scopes, None, match_mode, auto_build,
        )
    }
}

fn canonical_semantic_search_with_runner<R: CanonicalProjectIndexSearchRunner + ?Sized>(
    runner: &R,
    repo_path: &Path,
    kind: KnowledgeKind,
    query: &str,
    limit: usize,
) -> Result<Vec<SemanticSearchHit>, SemanticSearchFailure> {
    use crate::protocol::{IndexSearchScope, IndexSearchTarget};
    let scopes: &[_] = match kind {
        KnowledgeKind::Issue => &[IndexSearchScope::Issues, IndexSearchScope::Specs],
        KnowledgeKind::Spec => &[IndexSearchScope::Specs],
    };
    let outcome = runner
        .search(
            repo_path,
            query,
            scopes,
            crate::protocol::IndexSearchMatchMode::Semantic,
            false,
        )
        .map_err(semantic_failure_from_index_error)?;
    let mut hits = Vec::new();
    for result in outcome.results {
        let number = match (result.scope, result.target) {
            (IndexSearchScope::Issues, IndexSearchTarget::Issue { number })
                if kind == KnowledgeKind::Issue =>
            {
                number
            }
            (IndexSearchScope::Specs, IndexSearchTarget::Spec { spec_id }) => spec_id,
            _ => continue,
        };
        hits.push(SemanticSearchHit {
            number,
            distance: result.distance,
        });
        if hits.len() >= limit {
            break;
        }
    }
    Ok(hits)
}

impl TypedSemanticSearchClient for CanonicalSemanticSearchClient {
    fn search(
        &self,
        repo_path: &Path,
        kind: KnowledgeKind,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SemanticSearchHit>, SemanticSearchFailure> {
        canonical_semantic_search_with_runner(
            &ProductionProjectIndexSearchRunner,
            repo_path,
            kind,
            query,
            limit,
        )
    }
}

/// Classify a canonical index-search error into the Knowledge Bridge
/// semantic failure taxonomy (SPEC #3170 FR-097/FR-100): typed retryable
/// outcomes become `Transient` (they carry the retry directive), everything
/// else — including healthy-store `SEARCH_FAILED` and untyped errors — is
/// silent `Fatal` degradation.
fn semantic_failure_from_index_error(
    error: crate::index_search::IndexSearchAttemptError,
) -> SemanticSearchFailure {
    let reason = error.to_string();
    if error.retryable() {
        return SemanticSearchFailure::Transient {
            error_code: error
                .error_code()
                .unwrap_or("SEARCH_UNAVAILABLE")
                .to_string(),
            retry_after_ms: error.retry_after_ms().unwrap_or(5_000),
            reason,
        };
    }
    SemanticSearchFailure::Fatal { reason }
}

pub fn load_knowledge_bridge(
    repo_path: &Path,
    kind: KnowledgeKind,
    selected_number: Option<u64>,
    refresh: bool,
) -> Result<KnowledgeBridgeView, String> {
    if !repo_path.is_dir() {
        return Err(format!(
            "project root is not available: {}",
            repo_path.display()
        ));
    }

    if issue_cache_root_for_repo_path(repo_path).is_none() {
        return Ok(non_repo_view(kind));
    }

    if refresh {
        refresh_knowledge_bridge_cache(repo_path, true)?;
    }
    let cache = Cache::new(issue_cache_root_for_repo_path_or_detached(repo_path));
    let entries = load_cache_summaries(&cache)?;
    let linked_branches = load_linked_branches(repo_path);
    Ok(build_work_item_view(
        kind,
        &entries,
        linked_branches,
        selected_number,
    ))
}

/// Cache-backed single-entry detail (SPEC #3170 FR-102, T-947): reads
/// exactly the selected cache entry and builds its detail view. Never syncs
/// remotes, never rebuilds the list, never scans Sessions/Work.
pub fn load_knowledge_bridge_detail(
    repo_path: &Path,
    _kind: KnowledgeKind,
    number: u64,
) -> Result<KnowledgeDetailView, String> {
    if !repo_path.is_dir() {
        return Err(format!(
            "project root is not available: {}",
            repo_path.display()
        ));
    }
    if issue_cache_root_for_repo_path(repo_path).is_none() {
        return Err("Knowledge Bridge is available only for Git projects.".to_string());
    }
    let cache = Cache::new(issue_cache_root_for_repo_path_or_detached(repo_path));
    let entry = cache
        .load_entry(gwt_github::IssueNumber(number))
        .ok_or_else(|| format!("Issue #{number} not in local cache"))?;
    let linked_branches = load_linked_branches(repo_path);
    Ok(work_item_detail_view(&entry, &linked_branches))
}

const SUBTASK_MARKER: &str = "<!-- gwt-subtask --> ";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueSubtask {
    pub text: String,
    pub done: bool,
    pub remove_at: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IssueSubtaskChange {
    Add { title: String },
    Remove { start: usize, text: String },
}

struct IssueSubtaskSection {
    exists: bool,
    insert_at: usize,
    items: Vec<IssueSubtask>,
}

fn issue_subtask_section(body: &str) -> IssueSubtaskSection {
    use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};

    let mut heading = None;
    let mut section = None;
    let mut heading_text = String::new();
    let mut open_items = Vec::new();
    let mut result = IssueSubtaskSection {
        exists: false,
        insert_at: body.len(),
        items: Vec::new(),
    };
    for (event, range) in Parser::new_ext(body, Options::ENABLE_TASKLISTS).into_offset_iter() {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                if section.is_some_and(|section_level: HeadingLevel| level <= section_level) {
                    result.insert_at = range.start;
                    break;
                }
                heading = Some(level);
                heading_text.clear();
            }
            Event::Text(value) if heading.is_some() => heading_text.push_str(&value),
            Event::End(TagEnd::Heading(_)) => {
                let level = heading.take();
                if section.is_none()
                    && (heading_text == "子課題" || heading_text.eq_ignore_ascii_case("Subtasks"))
                {
                    section = level;
                    result.exists = true;
                }
            }
            Event::Start(Tag::Item) => open_items.push(range),
            Event::End(TagEnd::Item) => {
                open_items.pop();
            }
            Event::TaskListMarker(done) if result.exists => {
                let text = body[range.end..].lines().next().unwrap_or("").trim();
                let text = text.strip_prefix(SUBTASK_MARKER).unwrap_or(text);
                let remove_at = open_items.last().and_then(|item| {
                    let source = body[item.clone()].trim_end_matches(['\r', '\n']);
                    (!source.contains('\n')).then_some(item.start)
                });
                if !text.is_empty() {
                    result.items.push(IssueSubtask {
                        text: text.into(),
                        done,
                        remove_at,
                    });
                }
            }
            _ => {}
        }
    }
    result
}

pub fn edit_issue_subtask(
    repo_path: &Path,
    client: &dyn gwt_github::IssueClient,
    number: u64,
    change: &IssueSubtaskChange,
) -> Result<(), String> {
    let cache_root = issue_cache_root_for_repo_path(repo_path)
        .ok_or("Knowledge Bridge is available only for Git projects.")?;
    let cache = Cache::new(cache_root);
    let number = gwt_github::IssueNumber(number);
    // Multiple Issue windows can submit edits to the same GitHub body.
    static SUBTASK_EDIT: Mutex<()> = Mutex::new(());
    let _edit = SUBTASK_EDIT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let gwt_github::FetchResult::Updated(snapshot) = client
        .fetch(number, None)
        .map_err(|error| error.to_string())?
    else {
        return Err("Could not read the current issue description.".into());
    };
    if snapshot.state != IssueState::Open || has_gwt_spec_label(&snapshot.labels) {
        return Err("Subtasks can be edited on open issues.".into());
    }
    let body = edit_subtask_markdown(&snapshot.body, change)?;
    let updated = if body == snapshot.body {
        snapshot
    } else {
        let mut updated = client
            .patch_body(number, &body)
            .map_err(|error| error.to_string())?;
        updated.comments = snapshot.comments;
        updated
    };
    cache
        .write_snapshot(&updated)
        .map_err(|error| error.to_string())
}

fn edit_subtask_markdown(body: &str, change: &IssueSubtaskChange) -> Result<String, String> {
    let section = issue_subtask_section(body);
    let title = match change {
        IssueSubtaskChange::Add { title } => title.trim(),
        IssueSubtaskChange::Remove { start, text } => {
            if !section
                .items
                .iter()
                .any(|item| item.remove_at == Some(*start) && item.text == *text)
            {
                return Err("The subtask changed. Reload the issue and try again.".into());
            }
            let end = body[*start..]
                .find('\n')
                .map_or(body.len(), |end| start + end + 1);
            let mut updated = body.to_string();
            updated.replace_range(*start..end, "");
            return Ok(updated);
        }
    };
    if title.is_empty() || title.chars().any(char::is_control) || title.chars().count() > 200 {
        return Err("Enter a subtask title of 1–200 characters on one line.".into());
    }
    if section.items.iter().any(|item| item.text == title) {
        return Ok(body.to_string());
    }
    let (before, after) = body.split_at(section.insert_at);
    let mut result = before.trim_end_matches(['\r', '\n']).to_string();
    if !result.is_empty() {
        result.push_str("\n\n");
    }
    if !section.exists {
        result.push_str("## 子課題\n\n");
    }
    result.push_str("- [ ] ");
    // Keep titles such as "AC-1: ..." distinct from execution acceptance items.
    result.push_str(SUBTASK_MARKER);
    result.push_str(title);
    result.push('\n');
    if !after.is_empty() {
        result.push('\n');
        result.push_str(after);
    }
    Ok(result)
}

#[cfg(test)]
#[test]
fn issue_subtask_edits_use_the_same_markdown_items_as_progress() {
    let original = "Subtasks\n--------\n\n```md\n- [ ] Second\n```\n\n- [x] First\n\n## Acceptance criteria\n\n- [ ] AC-1: Keep this\n";
    let add = IssueSubtaskChange::Add {
        title: "Second".into(),
    };
    let added = edit_subtask_markdown(original, &add).unwrap();
    let progress = issue_subtask_section(&added);
    assert_eq!(
        progress
            .items
            .iter()
            .map(|item| (item.text.as_str(), item.done))
            .collect::<Vec<_>>(),
        [("First", true), ("Second", false)]
    );
    assert_eq!(edit_subtask_markdown(&added, &add).unwrap(), added);
    let remove = IssueSubtaskChange::Remove {
        start: progress.items[1].remove_at.unwrap(),
        text: "Second".into(),
    };
    let removed = edit_subtask_markdown(&added, &remove).unwrap();
    assert_eq!(issue_subtask_section(&removed).items.len(), 1);
    assert!(removed.contains("- [ ] AC-1: Keep this"));
    assert!(edit_subtask_markdown(&removed, &remove).is_err());
    assert!(edit_subtask_markdown("Existing description", &add)
        .unwrap()
        .contains("## 子課題\n\n- [ ] <!-- gwt-subtask --> Second"));
}

// Cache roots identify the shared project even when requests come from different worktrees.
// Weak entries retain a result only while that refresh still has callers.
#[derive(Default)]
struct KnowledgeCacheRefreshFlights {
    active: Mutex<HashMap<PathBuf, Weak<KnowledgeCacheRefreshFlight>>>,
}

#[derive(Default)]
struct KnowledgeCacheRefreshFlight {
    result: OnceLock<Result<bool, String>>,
}

impl KnowledgeCacheRefreshFlights {
    fn run(
        &self,
        cache_root: &Path,
        force: bool,
        mut refresh: impl FnMut() -> Result<bool, String>,
    ) -> Result<bool, String> {
        loop {
            let flight = self.join(cache_root);
            let result = flight.run(&mut refresh);
            // A forced request may have joined a non-forced TTL skip. Its next
            // flight must actually sync, while an active sync (or failure) is shared.
            if !force || result != Ok(false) {
                return result;
            }
        }
    }

    fn join(&self, cache_root: &Path) -> Arc<KnowledgeCacheRefreshFlight> {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        active.retain(|_, flight| flight.strong_count() > 0);
        if let Some(flight) = active
            .get(cache_root)
            .and_then(Weak::upgrade)
            .filter(|flight| flight.result.get() != Some(&Ok(false)))
        {
            return flight;
        }
        let flight = Arc::new(KnowledgeCacheRefreshFlight::default());
        active.insert(cache_root.to_path_buf(), Arc::downgrade(&flight));
        flight
    }
}

impl KnowledgeCacheRefreshFlight {
    fn run(&self, refresh: impl FnOnce() -> Result<bool, String>) -> Result<bool, String> {
        self.result.get_or_init(refresh).clone()
    }
}

pub fn refresh_knowledge_bridge_cache(repo_path: &Path, force: bool) -> Result<bool, String> {
    static FLIGHTS: OnceLock<KnowledgeCacheRefreshFlights> = OnceLock::new();

    if !repo_path.is_dir() || issue_cache_root_for_repo_path(repo_path).is_none() {
        return Ok(false);
    }
    let cache_root = issue_cache_root_for_repo_path_or_detached(repo_path);
    // Issue #8121: inside the TTL no sync runs and nothing can have changed,
    // so answer from the marker instead of fingerprinting the corpus twice.
    if !force
        && !crate::issue_cache::issue_cache_refresh_status(
            &cache_root,
            ISSUE_CACHE_TTL,
            gwt_core::timestamp::UtcTimestamp::now(),
        )
        .stale
    {
        return Ok(false);
    }
    FLIGHTS
        .get_or_init(KnowledgeCacheRefreshFlights::default)
        .run(&cache_root, force, || {
            let outcome = if force {
                sync_issue_cache_from_remote_with_fingerprint(repo_path, &cache_root)?
            } else {
                sync_issue_cache_from_remote_if_stale_with_fingerprint(
                    repo_path,
                    &cache_root,
                    ISSUE_CACHE_TTL,
                )?
            };
            if outcome.source_changed
                && crate::index_worker::detect_repo_hash(repo_path).is_some()
                && crate::index_worker::default_rebuild_runner(
                    repo_path,
                    crate::index_worker::IndexRebuildScope::Issues,
                    None,
                )
                .is_err()
            {
                tracing::debug!(
                    target: "gwt::knowledge_bridge",
                    error_code = "INDEX_REPAIR_FAILED",
                    "issue cache refresh succeeded but issue index rebuild failed"
                );
            }
            Ok(outcome.refreshed)
        })
}

pub fn search_knowledge_bridge(
    repo_path: &Path,
    kind: KnowledgeKind,
    query: &str,
    selected_number: Option<u64>,
) -> Result<KnowledgeBridgeView, String> {
    search_knowledge_bridge_outcome_with_typed_client(
        repo_path,
        kind,
        query,
        selected_number,
        &CanonicalSemanticSearchClient,
    )
    .map(|outcome| outcome.view)
}

/// Search completion carrying cache/local rows plus the optional typed
/// semantic retry directive (SPEC #3170 FR-098). This is the production
/// entry point for the Knowledge Bridge search surface.
pub fn search_knowledge_bridge_outcome(
    repo_path: &Path,
    kind: KnowledgeKind,
    query: &str,
    selected_number: Option<u64>,
) -> Result<KnowledgeSearchOutcome, String> {
    search_knowledge_bridge_outcome_with_typed_client(
        repo_path,
        kind,
        query,
        selected_number,
        &CanonicalSemanticSearchClient,
    )
}

/// SPEC-2017 US-8 — Apply a Kanban phase change to the GitHub Issue
/// owning `issue_number` and return the freshly-rebuilt
/// [`KnowledgeListItem`].
///
/// `target_phase` semantics:
/// - `None` → remove every `phase/*` label (Backlog drop)
/// - `Some(canonical)` → ensure exactly the matching `phase/<canonical>`
///   label is set, removing any other `phase/*` labels first
///
/// The function shells out to `gh issue edit --add-label / --remove-label`
/// (matching the existing `sync_issue_cache_from_remote` pattern) and
/// updates the local Issue cache via [`Cache::apply_phase_change`] so
/// subsequent [`load_knowledge_bridge`] calls reflect the change without
/// waiting for a full refresh.
///
/// Returns the rebuilt [`KnowledgeListItem`] on success, or a human-
/// readable error string on failure (network, permission, unknown phase,
/// missing cache entry).
pub fn update_knowledge_phase(
    repo_path: &Path,
    issue_number: u64,
    target_phase: Option<&str>,
) -> Result<KnowledgeListItem, String> {
    update_knowledge_phase_with_label_writer(
        repo_path,
        issue_number,
        target_phase,
        |labels_to_add, labels_to_remove| {
            crate::issue_cache::write_issue_labels_via_gh(
                repo_path,
                issue_number,
                labels_to_add,
                labels_to_remove,
            )
        },
    )
}

/// Internal seam that lets unit tests substitute a fake label writer
/// for the gh CLI shell-out. Production callers go through
/// [`update_knowledge_phase`] which always wires up the gh writer.
pub(crate) fn update_knowledge_phase_with_label_writer<F>(
    repo_path: &Path,
    issue_number: u64,
    target_phase: Option<&str>,
    label_writer: F,
) -> Result<KnowledgeListItem, String>
where
    F: FnOnce(&[String], &[String]) -> Result<(), String>,
{
    if let Some(value) = target_phase {
        if !KNOWLEDGE_PHASE_LABELS.contains(&value) {
            return Err(format!(
                "unknown phase '{value}' (expected one of {:?})",
                KNOWLEDGE_PHASE_LABELS
            ));
        }
    }
    let target_label = target_phase.map(|value| format!("phase/{value}"));
    write_knowledge_label_change(
        repo_path,
        issue_number,
        |labels| {
            let remove = labels
                .iter()
                .filter(|label| {
                    label.starts_with("phase/") && Some(label.as_str()) != target_label.as_deref()
                })
                .cloned()
                .collect();
            let add = target_label
                .iter()
                .filter(|target| !labels.contains(target))
                .cloned()
                .collect();
            (add, remove)
        },
        label_writer,
    )
}

/// Issue #7729 AC-1: include an Issue in, or exclude it from, autonomous
/// runs. The per-Issue opt-in is the `auto-merge` label the Monitor's
/// two-stage gate reads, so the write is that one label and nothing else.
pub fn set_knowledge_autonomous_target(
    repo_path: &Path,
    issue_number: u64,
    enabled: bool,
) -> Result<KnowledgeListItem, String> {
    set_knowledge_autonomous_target_with_label_writer(
        repo_path,
        issue_number,
        enabled,
        |labels_to_add, labels_to_remove| {
            crate::issue_cache::write_issue_labels_via_gh(
                repo_path,
                issue_number,
                labels_to_add,
                labels_to_remove,
            )
        },
    )
}

pub(crate) fn set_knowledge_autonomous_target_with_label_writer<F>(
    repo_path: &Path,
    issue_number: u64,
    enabled: bool,
    label_writer: F,
) -> Result<KnowledgeListItem, String>
where
    F: FnOnce(&[String], &[String]) -> Result<(), String>,
{
    let opt_in = crate::issue_monitor::AUTO_MERGE_LABEL;
    write_knowledge_label_change(
        repo_path,
        issue_number,
        |labels| {
            let included = crate::issue_monitor::labels_opt_into_autonomy(labels);
            match (enabled, included) {
                (true, false) => (vec![opt_in.to_string()], Vec::new()),
                (false, true) => (
                    Vec::new(),
                    labels
                        .iter()
                        .filter(|label| label.eq_ignore_ascii_case(opt_in))
                        .cloned()
                        .collect(),
                ),
                _ => (Vec::new(), Vec::new()),
            }
        },
        label_writer,
    )
}

/// Write one label change to GitHub and the local Issue cache, and return the
/// rebuilt list item. `plan` reads the cached labels and names what to add and
/// what to remove; an empty plan writes nothing.
fn write_knowledge_label_change<P, F>(
    repo_path: &Path,
    issue_number: u64,
    plan: P,
    label_writer: F,
) -> Result<KnowledgeListItem, String>
where
    P: FnOnce(&[String]) -> (Vec<String>, Vec<String>),
    F: FnOnce(&[String], &[String]) -> Result<(), String>,
{
    let cache_root = issue_cache_root_for_repo_path_or_detached(repo_path);
    let cache = Cache::new(cache_root);
    let entry = cache
        .load_entry(gwt_github::IssueNumber(issue_number))
        .ok_or_else(|| format!("Issue #{issue_number} not in local cache"))?;
    let (labels_to_add, labels_to_remove) = plan(&entry.snapshot.labels);
    if !labels_to_add.is_empty() || !labels_to_remove.is_empty() {
        label_writer(&labels_to_add, &labels_to_remove)?;
    }
    let mut updated_labels: Vec<String> = entry
        .snapshot
        .labels
        .iter()
        .filter(|label| !labels_to_remove.contains(label))
        .cloned()
        .collect();
    for label in &labels_to_add {
        if !updated_labels.contains(label) {
            updated_labels.push(label.clone());
        }
    }
    cache
        .apply_phase_change(gwt_github::IssueNumber(issue_number), updated_labels)
        .map_err(|error| format!("apply label change to cache: {error}"))?;
    let refreshed = cache
        .load_entry(gwt_github::IssueNumber(issue_number))
        .ok_or_else(|| format!("Issue #{issue_number} disappeared after cache update"))?;
    let linked_branches: HashMap<u64, Vec<String>> = HashMap::new();
    Ok(work_item_list_item(
        &IssueSummary::from(&refreshed.snapshot),
        &linked_branches,
        None,
    ))
}

#[cfg(test)]
pub(crate) fn search_knowledge_bridge_with_client<C: SemanticSearchClient + ?Sized>(
    repo_path: &Path,
    kind: KnowledgeKind,
    query: &str,
    selected_number: Option<u64>,
    client: &C,
) -> Result<KnowledgeBridgeView, String> {
    search_knowledge_bridge_outcome_with_typed_client(
        repo_path,
        kind,
        query,
        selected_number,
        &LegacyClientAdapter(client),
    )
    .map(|outcome| outcome.view)
}

#[cfg(test)]
pub(crate) fn search_knowledge_bridge_outcome_with_client<C: SemanticSearchClient + ?Sized>(
    repo_path: &Path,
    kind: KnowledgeKind,
    query: &str,
    selected_number: Option<u64>,
    client: &C,
) -> Result<KnowledgeSearchOutcome, String> {
    search_knowledge_bridge_outcome_with_typed_client(
        repo_path,
        kind,
        query,
        selected_number,
        &LegacyClientAdapter(client),
    )
}

fn search_knowledge_bridge_outcome_with_typed_client<C: TypedSemanticSearchClient + ?Sized>(
    repo_path: &Path,
    kind: KnowledgeKind,
    query: &str,
    selected_number: Option<u64>,
    client: &C,
) -> Result<KnowledgeSearchOutcome, String> {
    let query = query.trim();
    if query.is_empty() {
        return load_knowledge_bridge(repo_path, kind, selected_number, false).map(|view| {
            KnowledgeSearchOutcome {
                view,
                semantic_retry: None,
            }
        });
    }
    if !repo_path.is_dir() {
        return Err(format!(
            "project root is not available: {}",
            repo_path.display()
        ));
    }
    if issue_cache_root_for_repo_path(repo_path).is_none() {
        return Ok(KnowledgeSearchOutcome {
            view: non_repo_view(kind),
            semantic_retry: None,
        });
    }

    let cache = Cache::new(issue_cache_root_for_repo_path_or_detached(repo_path));
    let summaries = load_cache_summaries(&cache)?;
    let mut entries = summaries.iter().collect::<Vec<_>>();
    entries.sort_by(|left, right| issue_entry_sort(left, right));
    let linked_branches = load_linked_branches(repo_path);
    // FR-098/FR-100: a semantic failure never aborts the completion — the
    // cache-backed/local exact rows below stay usable. Typed transient
    // failures additionally carry the retry directive; the raw reason stays
    // backend-only.
    let (hits, semantic_retry) =
        match client.search(repo_path, kind, query, KNOWLEDGE_SEARCH_RESULT_LIMIT) {
            Ok(hits) => (hits, None),
            Err(failure) => {
                let directive = match &failure {
                    SemanticSearchFailure::Transient {
                        error_code,
                        retry_after_ms,
                        ..
                    } => Some(KnowledgeSemanticRetry {
                        error_code: error_code.clone(),
                        retryable: true,
                        retry_after_ms: *retry_after_ms,
                    }),
                    SemanticSearchFailure::Fatal { .. } => None,
                };
                let error_code = directive
                    .as_ref()
                    .map(|directive| directive.error_code.as_str())
                    .unwrap_or("SEARCH_FAILED");
                tracing::debug!(
                    target: "gwt::knowledge_bridge",
                    error_code,
                    "semantic search degraded; serving cache-backed results"
                );
                (Vec::new(), directive)
            }
        };

    let mut seen = HashSet::new();
    let mut list_items = Vec::new();
    for entry in entries
        .iter()
        .filter(|entry| is_exact_search_match(entry, query))
    {
        if seen.insert(entry.number) {
            list_items.push(work_item_list_item(entry, &linked_branches, Some(100)));
        }
    }

    let entries_by_number = entries
        .iter()
        .map(|entry| (entry.number, entry))
        .collect::<HashMap<_, _>>();
    for hit in hits {
        if !seen.insert(hit.number) {
            continue;
        }
        let Some(entry) = entries_by_number.get(&hit.number) else {
            continue;
        };
        list_items.push(work_item_list_item(
            entry,
            &linked_branches,
            hit.distance.map(distance_to_match_score),
        ));
        if list_items.len() >= KNOWLEDGE_SEARCH_RESULT_LIMIT {
            break;
        }
    }

    let selected_number = selected_number
        .filter(|selected| list_items.iter().any(|entry| entry.number == *selected))
        .or_else(|| list_items.first().map(|entry| entry.number));
    Ok(KnowledgeSearchOutcome {
        view: KnowledgeBridgeView {
            kind,
            entries: list_items,
            selected_number,
            empty_message: if selected_number.is_none() {
                Some("No semantic matches found.".to_string())
            } else {
                None
            },
            refresh_enabled: true,
            detail: None,
        },
        semantic_retry,
    })
}

fn load_cache_summaries(cache: &Cache) -> Result<std::sync::Arc<Vec<IssueSummary>>, String> {
    match cache.list_summaries() {
        Ok(entries) => Ok(entries),
        Err(gwt_github::CacheError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(std::sync::Arc::new(Vec::new()))
        }
        Err(error) => Err(format!("failed to read issue cache: {error}")),
    }
}

fn build_work_item_view(
    kind: KnowledgeKind,
    summaries: &[IssueSummary],
    linked_branches: HashMap<u64, Vec<String>>,
    selected_number: Option<u64>,
) -> KnowledgeBridgeView {
    let mut entries = summaries.iter().collect::<Vec<_>>();
    entries.sort_by(|left, right| issue_entry_sort(left, right));

    let list_items = entries
        .iter()
        .map(|entry| work_item_list_item(entry, &linked_branches, None))
        .collect::<Vec<_>>();
    let selected_number = selected_number
        .filter(|selected| entries.iter().any(|entry| entry.number == *selected))
        .or_else(|| entries.first().map(|entry| entry.number));
    KnowledgeBridgeView {
        kind,
        entries: list_items,
        selected_number,
        empty_message: if selected_number.is_none() {
            Some("No cached work items. Use Refresh to sync the cache.".to_string())
        } else {
            None
        },
        refresh_enabled: true,
        detail: None,
    }
}

fn non_repo_view(kind: KnowledgeKind) -> KnowledgeBridgeView {
    KnowledgeBridgeView {
        kind,
        entries: Vec::new(),
        selected_number: None,
        empty_message: Some("Knowledge Bridge is available only for Git projects.".to_string()),
        refresh_enabled: false,
        detail: None,
    }
}

fn knowledge_detail_section(
    title: impl Into<String>,
    body: impl Into<String>,
) -> KnowledgeDetailSection {
    let body = body.into();
    KnowledgeDetailSection {
        title: title.into(),
        body_html: Some(render_markdown_html(&body, MarkdownHtmlProfile::Knowledge)),
        body,
    }
}

fn work_item_list_item(
    entry: &IssueSummary,
    linked_branches: &HashMap<u64, Vec<String>>,
    match_score: Option<u8>,
) -> KnowledgeListItem {
    if has_gwt_spec_label(&entry.labels) {
        spec_list_item(entry, linked_branches, match_score)
    } else {
        issue_list_item(entry, linked_branches, match_score)
    }
}

fn issue_list_item(
    entry: &IssueSummary,
    linked_branches: &HashMap<u64, Vec<String>>,
    match_score: Option<u8>,
) -> KnowledgeListItem {
    let phase_info = extract_phase(&entry.labels);
    KnowledgeListItem {
        number: entry.number,
        title: entry.title.clone(),
        state: issue_state_label(entry.state),
        meta: format!("Updated {}", short_updated_at(&entry.updated_at)),
        labels: entry.labels.clone(),
        linked_branch_count: linked_branches
            .get(&entry.number)
            .map(Vec::len)
            .unwrap_or_default(),
        related_work_count: 0,
        related_session_count: 0,
        match_score,
        phase: phase_info.phase,
        has_unknown_phase: phase_info.has_unknown_phase,
        is_spec: phase_info.is_spec,
        autonomous_target: crate::issue_monitor::labels_opt_into_autonomy(&entry.labels),
        autonomous_target_label: crate::issue_monitor::AUTO_MERGE_LABEL.to_string(),
        parent_spec: parent_spec_from_body(&entry.body),
        monitor_state: None,
        queue_position: None,
        queued_by: None,
        exclusion_reason: None,
        related_work_refs: Vec::new(),
    }
}

fn spec_list_item(
    entry: &IssueSummary,
    linked_branches: &HashMap<u64, Vec<String>>,
    match_score: Option<u8>,
) -> KnowledgeListItem {
    let mut item = issue_list_item(entry, linked_branches, match_score);
    let phase = effective_spec_lifecycle_label(entry.state, &entry.labels);
    item.meta = format!("{phase} · Updated {}", short_updated_at(&entry.updated_at));
    item
}

fn work_item_detail_view(
    entry: &CacheEntry,
    linked_branches: &HashMap<u64, Vec<String>>,
) -> KnowledgeDetailView {
    if is_spec_entry(entry) {
        spec_detail_view(entry)
    } else {
        issue_detail_view(entry, linked_branches.get(&entry.snapshot.number.0))
    }
}

fn is_exact_search_match(entry: &IssueSummary, query: &str) -> bool {
    let query = query.trim();
    if query.is_empty() {
        return false;
    }
    let query_lower = query.to_lowercase();
    let number = entry.number.to_string();
    if query_lower.strip_prefix('#') == Some(number.as_str()) || query_lower == number {
        return true;
    }
    if entry.title.to_lowercase() == query_lower {
        return true;
    }
    entry
        .labels
        .iter()
        .any(|label| label.to_lowercase() == query_lower)
}

fn distance_to_match_score(distance: f64) -> u8 {
    ((1.0 - distance) * 100.0).round().clamp(0.0, 100.0) as u8
}

fn issue_detail_view(
    entry: &CacheEntry,
    linked_branches: Option<&Vec<String>>,
) -> KnowledgeDetailView {
    let mut sections = Vec::new();
    let body = entry.snapshot.body.trim();
    if !body.is_empty() {
        sections.push(knowledge_detail_section("Description", body));
    }
    for (index, comment) in entry.snapshot.comments.iter().enumerate() {
        let comment_body = comment.body.trim();
        if comment_body.is_empty() {
            continue;
        }
        sections.push(knowledge_detail_section(
            format!("Comment {}", index + 1),
            comment_body,
        ));
    }
    if let Some(branches) = linked_branches.filter(|branches| !branches.is_empty()) {
        sections.push(knowledge_detail_section(
            "Linked branches",
            linked_branches_markdown(branches),
        ));
    }
    if sections.is_empty() {
        sections.push(knowledge_detail_section(
            "Status",
            "No cached issue details available.",
        ));
    }

    KnowledgeDetailView {
        number: Some(entry.snapshot.number.0),
        title: entry.snapshot.title.clone(),
        subtitle: format!(
            "#{} · {} · Updated {}",
            entry.snapshot.number.0,
            issue_state_label(entry.snapshot.state),
            short_updated_at(&entry.snapshot.updated_at.0)
        ),
        state: issue_state_label(entry.snapshot.state),
        labels: entry.snapshot.labels.clone(),
        sections,
        launch_issue_number: Some(entry.snapshot.number.0),
        related_works: Vec::new(),
        subtasks: issue_subtask_section(&entry.snapshot.body).items,
    }
}

fn linked_branches_markdown(branches: &[String]) -> String {
    branches
        .iter()
        .map(|branch| format!("- `{}`", branch.replace('`', "\\`")))
        .collect::<Vec<_>>()
        .join("\n")
}

fn spec_detail_view(entry: &CacheEntry) -> KnowledgeDetailView {
    let mut sections = Vec::new();
    for name in ["spec", "plan", "tasks"] {
        if let Some(body) = entry.spec_body.sections.get(&SectionName(name.to_string())) {
            if !body.trim().is_empty() {
                sections.push(knowledge_detail_section(name, body.trim()));
            }
        }
    }
    for (name, body) in &entry.spec_body.sections {
        if matches!(name.0.as_str(), "spec" | "plan" | "tasks") || body.trim().is_empty() {
            continue;
        }
        sections.push(knowledge_detail_section(name.0.clone(), body.trim()));
    }
    if sections.is_empty() {
        sections.push(knowledge_detail_section(
            "Status",
            "No cached SPEC sections available.",
        ));
    }

    let phase = effective_spec_lifecycle_label(entry.snapshot.state, &entry.snapshot.labels);
    KnowledgeDetailView {
        number: Some(entry.snapshot.number.0),
        title: entry.snapshot.title.clone(),
        subtitle: format!(
            "#{} · {} · Updated {}",
            entry.snapshot.number.0,
            phase,
            short_updated_at(&entry.snapshot.updated_at.0)
        ),
        state: issue_state_label(entry.snapshot.state),
        labels: entry.snapshot.labels.clone(),
        sections,
        launch_issue_number: Some(entry.snapshot.number.0),
        related_works: Vec::new(),
        subtasks: Vec::new(),
    }
}

fn effective_spec_lifecycle_label(state: IssueState, labels: &[String]) -> &'static str {
    if state == IssueState::Closed {
        return "Done";
    }
    let phase_info = extract_phase(labels);
    phase_display_label(phase_info.phase.as_deref())
}

fn phase_display_label(phase: Option<&str>) -> &'static str {
    match phase {
        Some("draft") => "Draft",
        Some("planning") => "Planning",
        Some("implementation") => "Implementation",
        Some("review") => "Review",
        Some("done") => "Done",
        _ => "Backlog",
    }
}

fn issue_entry_sort(left: &IssueSummary, right: &IssueSummary) -> std::cmp::Ordering {
    let left_state = if left.state == IssueState::Open { 0 } else { 1 };
    let right_state = if right.state == IssueState::Open {
        0
    } else {
        1
    };
    left_state
        .cmp(&right_state)
        .then_with(|| right.updated_at.cmp(&left.updated_at))
        .then_with(|| left.number.cmp(&right.number))
}

fn issue_state_label(state: IssueState) -> String {
    match state {
        IssueState::Open => "open".to_string(),
        IssueState::Closed => "closed".to_string(),
    }
}

fn short_updated_at(updated_at: &str) -> String {
    updated_at.get(..10).unwrap_or(updated_at).to_string()
}

fn is_spec_entry(entry: &CacheEntry) -> bool {
    has_gwt_spec_label(&entry.snapshot.labels)
}

#[derive(Debug, Default, Deserialize)]
struct IssueBranchLinkStore {
    #[serde(default)]
    branches: HashMap<String, u64>,
}

fn load_linked_branches(repo_path: &Path) -> HashMap<u64, Vec<String>> {
    let Some(repo_hash) = crate::index_worker::detect_repo_hash(repo_path) else {
        return HashMap::new();
    };
    let path = gwt_cache_dir()
        .join("issue-links")
        .join(format!("{}.json", repo_hash.as_str()));
    let Ok(bytes) = std::fs::read(path) else {
        return HashMap::new();
    };
    let Ok(store) = serde_json::from_slice::<IssueBranchLinkStore>(&bytes) else {
        return HashMap::new();
    };

    let mut linked = HashMap::<u64, Vec<String>>::new();
    for (branch, issue_number) in store.branches {
        linked.entry(issue_number).or_default().push(branch);
    }
    for branches in linked.values_mut() {
        branches.sort();
    }
    linked
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::HashMap, fs, path::PathBuf};

    use gwt_github::{
        client::{CommentId, CommentSnapshot, IssueNumber, IssueSnapshot, IssueState, UpdatedAt},
        Cache,
    };

    use super::*;

    #[test]
    fn knowledge_cache_refresh_single_flight_runs_sync_and_rebuild_once() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Barrier,
        };

        let flights = KnowledgeCacheRefreshFlights::default();
        let joined = Barrier::new(8);
        let syncs = AtomicUsize::new(0);
        let rebuilds = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let requests: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        let _flight = flights.join(Path::new("project-cache"));
                        // All requests join the active generation before it completes.
                        joined.wait();
                        flights.run(Path::new("project-cache"), true, || {
                            syncs.fetch_add(1, Ordering::SeqCst);
                            rebuilds.fetch_add(1, Ordering::SeqCst);
                            Ok(true)
                        })
                    })
                })
                .collect();
            for request in requests {
                assert_eq!(request.join().expect("refresh thread"), Ok(true));
            }
        });
        assert_eq!(
            syncs.load(Ordering::SeqCst),
            1,
            "one remote sync for eight requests"
        );
        assert_eq!(
            rebuilds.load(Ordering::SeqCst),
            1,
            "one index rebuild for eight requests"
        );
    }

    #[test]
    fn knowledge_cache_refresh_single_flight_shares_failure_and_allows_retry() {
        let flights = KnowledgeCacheRefreshFlights::default();
        let cache = Path::new("project-cache");
        let leader = flights.join(cache);
        let follower = flights.join(cache);
        assert_eq!(
            flights.run(cache, false, || Err("sync failed".into())),
            Err("sync failed".into())
        );
        assert_eq!(
            flights.run(cache, true, || panic!("must share the failed sync")),
            Err("sync failed".into())
        );
        drop(leader);
        drop(follower);
        assert_eq!(flights.run(cache, true, || Ok(true)), Ok(true));
    }

    #[test]
    fn knowledge_cache_refresh_single_flight_keeps_projects_independent() {
        let flights = KnowledgeCacheRefreshFlights::default();
        // Running another project from inside the first cannot deadlock on a global lock.
        assert_eq!(
            flights.run(Path::new("project-a"), false, || {
                flights.run(Path::new("project-b"), false, || Ok(false))
            }),
            Ok(false)
        );
    }

    #[test]
    fn knowledge_cache_refresh_single_flight_force_waits_then_syncs_after_fresh_skip() {
        use std::{
            sync::{
                atomic::{AtomicUsize, Ordering},
                mpsc, Barrier,
            },
            time::{Duration, Instant},
        };

        let flights = KnowledgeCacheRefreshFlights::default();
        let cache = Path::new("project-cache");
        let flight = flights.join(cache);
        let release = Barrier::new(2);
        let (entered, started) = mpsc::channel();
        let syncs = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let ordinary = scope.spawn(|| {
                flights.run(cache, false, || {
                    entered.send(()).expect("signal TTL check");
                    release.wait();
                    Ok(false)
                })
            });
            started
                .recv_timeout(Duration::from_secs(30))
                .expect("TTL check started");
            let forced = scope.spawn(|| {
                flights.run(cache, true, || {
                    syncs.fetch_add(1, Ordering::SeqCst);
                    Ok(true)
                })
            });
            // Observe that the forced request joined before allowing the TTL skip to finish.
            let deadline = Instant::now() + Duration::from_secs(30);
            while Arc::strong_count(&flight) < 3 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
            let joined = Arc::strong_count(&flight) >= 3;
            release.wait();
            assert_eq!(ordinary.join().expect("ordinary refresh"), Ok(false));
            assert_eq!(forced.join().expect("forced refresh"), Ok(true));
            assert!(joined, "forced request must wait for the active flight");
        });
        assert_eq!(syncs.load(Ordering::SeqCst), 1);
    }

    use gwt_core::test_support::ScopedEnvVar;

    fn init_repo(repo: &Path) {
        fs::create_dir_all(repo).expect("create repo");
        let mut init_cmd = gwt_core::process::hidden_command("git");
        init_cmd.args(["init", "--quiet"]).current_dir(repo);
        gwt_core::process::scrub_git_env(&mut init_cmd);
        let init = init_cmd.output().expect("git init");
        assert!(init.status.success(), "git init failed");

        let mut remote_cmd = gwt_core::process::hidden_command("git");
        remote_cmd
            .args([
                "remote",
                "add",
                "origin",
                "https://github.com/example/repo.git",
            ])
            .current_dir(repo);
        gwt_core::process::scrub_git_env(&mut remote_cmd);
        let remote = remote_cmd.output().expect("git remote add");
        assert!(remote.status.success(), "git remote add failed");
    }

    #[cfg(unix)]
    fn init_workspace_home_with_child_bare(workspace_home: &Path) -> PathBuf {
        fs::create_dir_all(workspace_home).expect("create workspace home");
        let bare_repo = workspace_home.join("repo.git");
        let init = gwt_core::process::hidden_command("git")
            .args(["init", "--bare", bare_repo.to_str().unwrap()])
            .output()
            .expect("git init bare");
        assert!(
            init.status.success(),
            "git init bare failed: {}",
            String::from_utf8_lossy(&init.stderr)
        );
        let remote = gwt_core::process::hidden_command("git")
            .args([
                "-C",
                bare_repo.to_str().unwrap(),
                "remote",
                "add",
                "origin",
                "https://github.com/example/workspace-home.git",
            ])
            .output()
            .expect("git remote add");
        assert!(
            remote.status.success(),
            "git remote add failed: {}",
            String::from_utf8_lossy(&remote.stderr)
        );
        bare_repo
    }

    #[cfg(unix)]
    fn write_fake_project_index_python_requiring_cwd(
        expected_cwd: &Path,
        cwd_log: &Path,
        project_root_log: &Path,
    ) {
        use std::os::unix::fs::PermissionsExt;

        let legacy_python = PathBuf::from(std::env::var_os("HOME").expect("HOME"))
            .join(".gwt")
            .join("runtime")
            .join("chroma-venv")
            .join("bin")
            .join("python3");
        let script = format!(
            "#!/bin/sh\n\
for arg in \"$@\"; do\n\
  if [ \"$arg\" = \"-c\" ]; then\n\
    exit 0\n\
  fi\n\
done\n\
case \"$*\" in\n\
  *\"-m pip\"*) exit 0 ;;\n\
  *\"--action probe\"*) exit 0 ;;\n\
esac\n\
project_root=\"\"\n\
previous=\"\"\n\
for arg in \"$@\"; do\n\
  if [ \"$previous\" = \"--project-root\" ]; then\n\
    project_root=\"$arg\"\n\
  fi\n\
  previous=\"$arg\"\n\
done\n\
printf '%s\\n' \"$PWD\" > '{}'\n\
printf '%s\\n' \"$project_root\" > '{}'\n\
if [ \"$PWD\" != '{}' ]; then\n\
  printf '%s\\n' \"wrong cwd: $PWD\" >&2\n\
  exit 1\n\
fi\n\
if [ \"$project_root\" != '{}' ]; then\n\
  printf '%s\\n' \"wrong project root: $project_root\" >&2\n\
  exit 1\n\
fi\n\
case \"$*\" in\n\
  *\"--action search-multi\"*|*\"--action search-issues\"*)\n\
    printf '%s\\n' '{{\"ok\":true,\"issueResults\":[{{\"number\":43,\"distance\":0.25}}]}}'\n\
    exit 0\n\
    ;;\n\
  *\"--action index-\"*)\n\
    printf '%s\\n' '{{\"ok\":true}}'\n\
    exit 0\n\
    ;;\n\
esac\n\
printf '%s\\n' '{{\"ok\":false,\"error\":\"unexpected fake python invocation\"}}'\n\
exit 1\n",
            cwd_log.display(),
            project_root_log.display(),
            expected_cwd.display(),
            expected_cwd.display()
        );
        let pythons: [PathBuf; 2] = [
            legacy_python,
            gwt_core::runtime::project_index_python_path(),
        ];
        for python in pythons {
            fs::create_dir_all(python.parent().expect("fake python parent"))
                .expect("create fake python dir");
            fs::write(&python, &script).expect("write fake python");
            fs::set_permissions(&python, fs::Permissions::from_mode(0o755))
                .expect("chmod fake python");
        }
    }

    fn issue_snapshot(
        number: u64,
        title: &str,
        body: &str,
        labels: &[&str],
        state: IssueState,
    ) -> IssueSnapshot {
        IssueSnapshot {
            author_login: None,
            number: IssueNumber(number),
            title: title.to_string(),
            body: body.to_string(),
            labels: labels.iter().map(|label| (*label).to_string()).collect(),
            state,
            updated_at: UpdatedAt::new("2026-04-20T12:34:56Z"),
            comments: vec![CommentSnapshot {
                id: CommentId(41),
                body: "Follow-up detail".to_string(),
                updated_at: UpdatedAt::new("2026-04-20T12:35:00Z"),
            }],
        }
    }

    fn spec_snapshot(number: u64) -> IssueSnapshot {
        issue_snapshot(
            number,
            "Coverage SPEC",
            r#"<!-- gwt-spec id=2001 version=1 -->
<!-- sections:
spec=body
plan=body
tasks=body
notes=body
-->
<!-- artifact:spec BEGIN -->
Raise project coverage to 90%.
<!-- artifact:spec END -->

<!-- artifact:plan BEGIN -->
1. Add tests.
<!-- artifact:plan END -->

<!-- artifact:tasks BEGIN -->
- [ ] Add push-time gate.
<!-- artifact:tasks END -->

<!-- artifact:notes BEGIN -->
Extra context.
<!-- artifact:notes END -->
"#,
            &["gwt-spec", "phase/in-progress"],
            IssueState::Open,
        )
    }

    fn write_issue_links(repo_path: &Path, links: &[(&str, u64)]) {
        let repo_hash = crate::index_worker::detect_repo_hash(repo_path).expect("repo hash");
        let path = gwt_cache_dir()
            .join("issue-links")
            .join(format!("{}.json", repo_hash.as_str()));
        fs::create_dir_all(path.parent().expect("issue links dir"))
            .expect("create issue-links dir");
        let branches = links
            .iter()
            .map(|(branch, issue)| ((*branch).to_string(), *issue))
            .collect::<HashMap<_, _>>();
        let bytes = serde_json::to_vec(&serde_json::json!({ "branches": branches }))
            .expect("serialize links");
        fs::write(path, bytes).expect("write links");
    }

    #[test]
    fn knowledge_kind_rejects_removed_pr_wire_value() {
        assert!(serde_json::from_str::<KnowledgeKind>(r#""pr""#).is_err());
    }

    #[test]
    fn load_knowledge_bridge_returns_non_repo_view() {
        let dir = tempfile::tempdir().expect("tempdir");

        let issue_view = load_knowledge_bridge(dir.path(), KnowledgeKind::Issue, None, false)
            .expect("issue view");
        assert_eq!(issue_view.kind, KnowledgeKind::Issue);
        assert!(!issue_view.refresh_enabled);
        assert_eq!(
            issue_view.empty_message.as_deref(),
            Some("Knowledge Bridge is available only for Git projects.")
        );
        assert!(issue_view.detail.is_none());
    }

    #[test]
    fn load_knowledge_bridge_builds_issue_and_spec_views_from_cache() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());

        let repo = home.path().join("repo");
        init_repo(&repo);

        let cache_root =
            crate::issue_cache::issue_cache_root_for_repo_path(&repo).expect("repo cache root");
        let cache = Cache::new(cache_root);
        cache
            .write_snapshot(&issue_snapshot(
                11,
                "Coverage bug",
                "Need more tests.",
                &["bug"],
                IssueState::Open,
            ))
            .expect("write issue snapshot");
        cache
            .write_snapshot(&spec_snapshot(22))
            .expect("write spec snapshot");
        write_issue_links(
            &repo,
            &[
                ("feature/coverage", 11),
                ("feature/coverage-followup", 11),
                ("spec/coverage", 22),
            ],
        );

        let issue_view = load_knowledge_bridge(&repo, KnowledgeKind::Issue, Some(11), false)
            .expect("issue bridge");
        let issue_entry = issue_view
            .entries
            .iter()
            .find(|entry| entry.number == 11)
            .expect("issue entry");
        assert!(
            issue_view
                .entries
                .iter()
                .any(|entry| entry.number == 22 && entry.is_spec),
            "Issue view must be the unified Work Item list and include gwt-spec tagged Issues"
        );
        assert_eq!(issue_entry.linked_branch_count, 2);
        assert_eq!(issue_entry.monitor_state, None);
        assert_eq!(issue_entry.queue_position, None);
        assert_eq!(issue_entry.exclusion_reason, None);
        assert_eq!(issue_view.selected_number, Some(11));
        assert!(issue_view.detail.is_none());
        let issue_detail =
            load_knowledge_bridge_detail(&repo, KnowledgeKind::Issue, 11).expect("issue detail");
        assert_eq!(issue_detail.launch_issue_number, Some(11));
        assert!(issue_detail
            .sections
            .iter()
            .any(|section| section.title == "Description" && section.body == "Need more tests."));
        assert!(issue_detail
            .sections
            .iter()
            .any(|section| section.title == "Comment 1" && section.body == "Follow-up detail"));
        assert!(issue_detail
            .sections
            .iter()
            .any(|section| section.title == "Linked branches"
                && section.body == "- `feature/coverage`\n- `feature/coverage-followup`"));

        let spec_view = load_knowledge_bridge(&repo, KnowledgeKind::Spec, Some(22), false)
            .expect("spec bridge");
        let spec_entry = spec_view
            .entries
            .iter()
            .find(|entry| entry.number == 22)
            .expect("spec entry");
        assert_eq!(spec_entry.linked_branch_count, 1);
        assert_eq!(spec_entry.monitor_state, None);
        assert_eq!(spec_entry.queue_position, None);
        assert_eq!(spec_entry.exclusion_reason, None);
        assert!(spec_entry.meta.contains("Backlog"));
        assert!(!spec_entry.meta.contains("phase/in-progress"));
        assert!(spec_view.detail.is_none());
        let spec_detail =
            load_knowledge_bridge_detail(&repo, KnowledgeKind::Spec, 22).expect("spec detail");
        assert_eq!(spec_detail.launch_issue_number, Some(22));
        assert!(spec_detail.subtitle.contains("Backlog"));
        assert!(!spec_detail.subtitle.contains("phase/in-progress"));
        assert!(spec_detail
            .sections
            .iter()
            .any(|section| section.title == "spec"
                && section.body.contains("Raise project coverage")));
        assert!(spec_detail
            .sections
            .iter()
            .any(|section| section.title == "plan"));
        assert!(spec_detail
            .sections
            .iter()
            .any(|section| section.title == "tasks"));
        assert!(spec_detail
            .sections
            .iter()
            .any(|section| section.title == "notes"));

        let unified_selected = load_knowledge_bridge(&repo, KnowledgeKind::Issue, Some(22), false)
            .expect("unified work item bridge");
        assert_eq!(unified_selected.selected_number, Some(22));
        assert!(unified_selected.detail.is_none());
        let unified_detail = load_knowledge_bridge_detail(&repo, KnowledgeKind::Issue, 22)
            .expect("unified work item detail");
        assert_eq!(unified_detail.launch_issue_number, Some(22));
        assert!(unified_detail
            .sections
            .iter()
            .any(|section| section.title == "spec"));
    }

    #[test]
    fn detail_loader_reads_exactly_the_requested_cache_entry() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let repo = home.path().join("repo");
        init_repo(&repo);
        let cache_root =
            crate::issue_cache::issue_cache_root_for_repo_path(&repo).expect("repo cache root");
        let cache = Cache::new(cache_root);
        cache
            .write_snapshot(&issue_snapshot(
                41,
                "First cache entry",
                "Wrong body",
                &["bug"],
                IssueState::Open,
            ))
            .expect("write first entry");
        cache
            .write_snapshot(&issue_snapshot(
                43,
                "Requested cache entry",
                "Requested body",
                &["bug"],
                IssueState::Open,
            ))
            .expect("write requested entry");

        let detail = load_knowledge_bridge_detail(&repo, KnowledgeKind::Issue, 43)
            .expect("load requested detail");

        assert_eq!(detail.number, Some(43));
        assert_eq!(detail.title, "Requested cache entry");
        assert!(detail
            .sections
            .iter()
            .any(|section| section.body == "Requested body"));
        let source = include_str!("knowledge_bridge.rs");
        let detail_loader = source
            .split("pub fn load_knowledge_bridge_detail")
            .nth(1)
            .and_then(|tail| tail.split("pub fn refresh_knowledge_bridge_cache").next())
            .expect("detail loader source");
        assert!(detail_loader.contains(".load_entry("));
        assert!(!detail_loader.contains(".list_entries("));
        assert!(!detail_loader.contains("load_local_cache_entries_for_repo"));
    }

    #[test]
    fn closed_spec_uses_done_as_effective_lifecycle_even_with_stale_phase_label() {
        let cache_dir = tempfile::tempdir().expect("temp cache");
        let cache = Cache::new(cache_dir.path().to_path_buf());
        let mut snapshot = spec_snapshot(23);
        snapshot.title = "Closed stale SPEC".to_string();
        snapshot.labels = vec!["gwt-spec".to_string(), "phase/implementation".to_string()];
        snapshot.state = IssueState::Closed;
        cache
            .write_snapshot(&snapshot)
            .expect("write stale closed spec");
        let entry = cache
            .load_entry(gwt_github::IssueNumber(23))
            .expect("load stale closed spec");

        let list_item = spec_list_item(&IssueSummary::from(&entry.snapshot), &HashMap::new(), None);
        assert_eq!(list_item.phase.as_deref(), Some("implementation"));
        assert!(list_item.meta.contains("Done"));
        assert!(!list_item.meta.contains("phase/implementation"));

        let detail = spec_detail_view(&entry);
        assert_eq!(detail.state, "closed");
        assert!(detail.subtitle.contains("Done"));
        assert!(!detail.subtitle.contains("phase/implementation"));
    }

    #[test]
    fn parent_spec_from_body_reads_the_first_related_specs_reference() {
        // SPEC-3885 FR-018: every accepted reference form resolves to the same
        // owner number, and only the first reference in the section counts.
        for body in [
            "## Related SPECs\n\nSPEC-3671\n",
            "## Related SPECs\n\nSPEC #3671\n",
            "## Related SPECs\n\n#3671\n",
            "## Related SPECs\n\nOwner: SPEC #3671\n",
            "## Related SPECs\n\n- SPEC-3671 (parent)\n- SPEC-2805\n",
            "# Body\n\n## related specs\n\n#3671\n",
        ] {
            assert_eq!(
                parent_spec_from_body(body),
                Some(3671),
                "body did not resolve to the owner SPEC: {body:?}"
            );
        }
    }

    #[test]
    fn parent_spec_from_body_is_none_without_a_usable_reference() {
        for body in [
            "",
            "Body without the section.\n\n#3671\n",
            "## Related SPECs\n\nNone\n",
            "## Related SPECs\n\n## Out of Scope\n\n#3671\n",
            "## Related SPECs\n",
        ] {
            assert_eq!(
                parent_spec_from_body(body),
                None,
                "body unexpectedly resolved to an owner SPEC: {body:?}"
            );
        }
    }

    #[test]
    fn issue_list_item_projects_the_parent_spec_from_the_body() {
        let cache_dir = tempfile::tempdir().expect("temp cache");
        let cache = Cache::new(cache_dir.path().to_path_buf());

        let child = issue_snapshot(
            4101,
            "Child issue",
            "Summary\n\n## Related SPECs\n\nOwner: SPEC #3885\n",
            &["bug"],
            IssueState::Open,
        );
        cache.write_snapshot(&child).expect("write child issue");
        let child_entry = cache
            .load_entry(gwt_github::IssueNumber(4101))
            .expect("load child issue");
        assert_eq!(
            issue_list_item(
                &IssueSummary::from(&child_entry.snapshot),
                &HashMap::new(),
                None
            )
            .parent_spec,
            Some(3885)
        );

        let orphan = issue_snapshot(
            4102,
            "Orphan issue",
            "Summary\n\n## Related SPECs\n\nNone\n",
            &["bug"],
            IssueState::Open,
        );
        cache.write_snapshot(&orphan).expect("write orphan issue");
        let orphan_entry = cache
            .load_entry(gwt_github::IssueNumber(4102))
            .expect("load orphan issue");
        assert_eq!(
            issue_list_item(
                &IssueSummary::from(&orphan_entry.snapshot),
                &HashMap::new(),
                None
            )
            .parent_spec,
            None
        );

        // A gwt-spec row carries the same projection so a nested SPEC keeps its
        // own parent when the list groups rows.
        let mut nested_spec = spec_snapshot(4103);
        nested_spec
            .body
            .push_str("\n## Related SPECs\n\nSPEC-3885\n");
        cache
            .write_snapshot(&nested_spec)
            .expect("write nested spec");
        let nested_entry = cache
            .load_entry(gwt_github::IssueNumber(4103))
            .expect("load nested spec");
        assert_eq!(
            spec_list_item(
                &IssueSummary::from(&nested_entry.snapshot),
                &HashMap::new(),
                None
            )
            .parent_spec,
            Some(3885)
        );
    }

    #[test]
    fn knowledge_detail_sections_include_sanitized_markdown_html() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());

        let repo = home.path().join("repo");
        init_repo(&repo);

        let raw_body = concat!(
            "# Markdown title\n\n",
            "- [x] Accepted item\n",
            "- Plain item\n\n",
            "| Key | Value |\n",
            "| --- | --- |\n",
            "| A | B |\n\n",
            "<script>alert('xss')</script>\n",
            "<a href=\"javascript:alert(1)\" onclick=\"alert(2)\">bad link</a>\n",
        );
        let cache_root =
            crate::issue_cache::issue_cache_root_for_repo_path(&repo).expect("repo cache root");
        Cache::new(cache_root)
            .write_snapshot(&issue_snapshot(
                31,
                "Markdown issue",
                raw_body,
                &["bug"],
                IssueState::Open,
            ))
            .expect("write markdown issue snapshot");

        let detail =
            load_knowledge_bridge_detail(&repo, KnowledgeKind::Issue, 31).expect("issue detail");
        let description = detail
            .sections
            .iter()
            .find(|section| section.title == "Description")
            .expect("description section");

        assert_eq!(description.body, raw_body.trim());
        let html = description
            .body_html
            .as_deref()
            .expect("description should include sanitized markdown html");
        assert!(html.contains("<h1>Markdown title</h1>"), "{html}");
        assert!(html.contains("<table>"), "{html}");
        assert!(html.contains("type=\"checkbox\""), "{html}");
        assert!(html.contains("disabled"), "{html}");
        assert!(html.contains("checked"), "{html}");
        assert!(!html.contains("<script"), "{html}");
        assert!(!html.contains("onclick"), "{html}");
        assert!(!html.contains("javascript:"), "{html}");
    }

    #[derive(Debug, Default)]
    struct FakeSemanticSearchClient {
        hits: Vec<SemanticSearchHit>,
    }

    impl SemanticSearchClient for FakeSemanticSearchClient {
        fn search(
            &self,
            _repo_path: &Path,
            _kind: KnowledgeKind,
            _query: &str,
            _limit: usize,
        ) -> Result<Vec<SemanticSearchHit>, String> {
            Ok(self.hits.clone())
        }
    }

    /// Fake client that fails every semantic attempt with the configured
    /// typed failure (SPEC #3170 T-944).
    #[derive(Debug)]
    struct FailingSemanticSearchClient {
        failure: SemanticSearchFailure,
    }

    impl TypedSemanticSearchClient for FailingSemanticSearchClient {
        fn search(
            &self,
            _repo_path: &Path,
            _kind: KnowledgeKind,
            _query: &str,
            _limit: usize,
        ) -> Result<Vec<SemanticSearchHit>, SemanticSearchFailure> {
            Err(self.failure.clone())
        }
    }

    struct LegacyFailingSemanticSearchClient {
        reason: String,
    }

    impl SemanticSearchClient for LegacyFailingSemanticSearchClient {
        fn search(
            &self,
            _repo_path: &Path,
            _kind: KnowledgeKind,
            _query: &str,
            _limit: usize,
        ) -> Result<Vec<SemanticSearchHit>, String> {
            Err(self.reason.clone())
        }
    }

    #[derive(Debug, Clone, PartialEq)]
    struct CanonicalSearchCall {
        repo_path: PathBuf,
        query: String,
        scopes: Vec<crate::protocol::IndexSearchScope>,
        match_mode: crate::protocol::IndexSearchMatchMode,
        auto_build: bool,
    }

    struct FakeCanonicalProjectIndexRunner {
        outcome: RefCell<
            Option<
                Result<
                    crate::index_search::ProjectIndexSearchOutcome,
                    crate::index_search::IndexSearchAttemptError,
                >,
            >,
        >,
        calls: RefCell<Vec<CanonicalSearchCall>>,
    }

    impl FakeCanonicalProjectIndexRunner {
        fn new(
            outcome: Result<
                crate::index_search::ProjectIndexSearchOutcome,
                crate::index_search::IndexSearchAttemptError,
            >,
        ) -> Self {
            Self {
                outcome: RefCell::new(Some(outcome)),
                calls: RefCell::new(Vec::new()),
            }
        }
    }

    impl CanonicalProjectIndexSearchRunner for FakeCanonicalProjectIndexRunner {
        fn search(
            &self,
            repo_path: &Path,
            query: &str,
            scopes: &[crate::protocol::IndexSearchScope],
            match_mode: crate::protocol::IndexSearchMatchMode,
            auto_build: bool,
        ) -> Result<
            crate::index_search::ProjectIndexSearchOutcome,
            crate::index_search::IndexSearchAttemptError,
        > {
            self.calls.borrow_mut().push(CanonicalSearchCall {
                repo_path: repo_path.to_path_buf(),
                query: query.to_string(),
                scopes: scopes.to_vec(),
                match_mode,
                auto_build,
            });
            self.outcome
                .borrow_mut()
                .take()
                .expect("one canonical runner invocation")
        }
    }

    fn project_index_result(
        scope: crate::protocol::IndexSearchScope,
        target: crate::protocol::IndexSearchTarget,
        distance: f64,
    ) -> crate::protocol::IndexSearchResult {
        crate::protocol::IndexSearchResult {
            scope,
            title: "result".to_string(),
            subtitle: String::new(),
            preview: String::new(),
            distance: Some(distance),
            match_mode: Some(crate::protocol::IndexSearchMatchMode::Semantic),
            matched_terms: Vec::new(),
            missing_terms: Vec::new(),
            target,
        }
    }

    #[test]
    fn canonical_runner_contract_is_cross_platform_and_rejects_cross_kind_targets() {
        let repo = Path::new("canonical-repo");
        let issue_runner = FakeCanonicalProjectIndexRunner::new(Ok(
            crate::index_search::ProjectIndexSearchOutcome {
                results: vec![
                    project_index_result(
                        crate::protocol::IndexSearchScope::Issues,
                        crate::protocol::IndexSearchTarget::Spec { spec_id: 99 },
                        0.01,
                    ),
                    project_index_result(
                        crate::protocol::IndexSearchScope::Issues,
                        crate::protocol::IndexSearchTarget::Issue { number: 42 },
                        0.02,
                    ),
                    project_index_result(
                        crate::protocol::IndexSearchScope::Specs,
                        crate::protocol::IndexSearchTarget::Spec { spec_id: 1939 },
                        0.03,
                    ),
                ],
                ..Default::default()
            },
        ));
        let issue_hits = canonical_semantic_search_with_runner(
            &issue_runner,
            repo,
            KnowledgeKind::Issue,
            "issue query",
            10,
        )
        .expect("issue search");
        assert_eq!(
            issue_hits,
            vec![
                SemanticSearchHit {
                    number: 42,
                    distance: Some(0.02)
                },
                SemanticSearchHit {
                    number: 1939,
                    distance: Some(0.03)
                }
            ]
        );
        assert_eq!(
            issue_runner.calls.borrow().as_slice(),
            &[CanonicalSearchCall {
                repo_path: repo.to_path_buf(),
                query: "issue query".to_string(),
                scopes: vec![
                    crate::protocol::IndexSearchScope::Issues,
                    crate::protocol::IndexSearchScope::Specs,
                ],
                match_mode: crate::protocol::IndexSearchMatchMode::Semantic,
                auto_build: false,
            }]
        );

        let spec_runner = FakeCanonicalProjectIndexRunner::new(Ok(
            crate::index_search::ProjectIndexSearchOutcome {
                results: vec![
                    project_index_result(
                        crate::protocol::IndexSearchScope::Specs,
                        crate::protocol::IndexSearchTarget::Issue { number: 7 },
                        0.01,
                    ),
                    project_index_result(
                        crate::protocol::IndexSearchScope::Specs,
                        crate::protocol::IndexSearchTarget::Spec { spec_id: 1939 },
                        0.03,
                    ),
                ],
                ..Default::default()
            },
        ));
        let spec_hits = canonical_semantic_search_with_runner(
            &spec_runner,
            repo,
            KnowledgeKind::Spec,
            "spec query",
            10,
        )
        .expect("spec search");
        assert_eq!(
            spec_hits,
            vec![SemanticSearchHit {
                number: 1939,
                distance: Some(0.03)
            }]
        );
        assert_eq!(
            spec_runner.calls.borrow()[0].scopes,
            vec![crate::protocol::IndexSearchScope::Specs]
        );
        assert!(!spec_runner.calls.borrow()[0].auto_build);
    }

    #[test]
    fn canonical_runner_failure_matrix_preserves_only_typed_transient_codes() {
        let repo = Path::new("canonical-repo");
        let cases = [
            (
                crate::index_search::IndexSearchAttemptError::Public(
                    crate::index_search::IndexSearchError::NotReady(
                        crate::index_search::IndexSearchNotReady {
                            reason: "missing".to_string(),
                            affected_scopes: vec!["issues".to_string()],
                            waited_ms: 0,
                            retry_after_ms: 5_000,
                            rebuild_in_progress: false,
                            rebuilding_scopes: Vec::new(),
                        },
                    ),
                ),
                Some("INDEX_NOT_READY"),
            ),
            (
                crate::index_search::IndexSearchAttemptError::Unavailable(
                    crate::index_search::IndexSearchUnavailable {
                        reason: "spawn".to_string(),
                        retry_after_ms: 5_000,
                        holder: None,
                    },
                ),
                Some("SEARCH_UNAVAILABLE"),
            ),
            (
                crate::index_search::IndexSearchAttemptError::Public(
                    crate::index_search::IndexSearchError::SearchFailed(
                        crate::index_search::IndexSearchFailed {
                            reason: "query".to_string(),
                            affected_scopes: vec!["issues".to_string()],
                        },
                    ),
                ),
                None,
            ),
            (
                crate::index_search::IndexSearchAttemptError::Public(
                    crate::index_search::IndexSearchError::Other("malformed".to_string()),
                ),
                None,
            ),
        ];

        for (error, expected_code) in cases {
            let runner = FakeCanonicalProjectIndexRunner::new(Err(error));
            let failure = canonical_semantic_search_with_runner(
                &runner,
                repo,
                KnowledgeKind::Issue,
                "probe",
                10,
            )
            .expect_err("runner failure");
            let actual_code = match failure {
                SemanticSearchFailure::Transient { error_code, .. } => Some(error_code),
                SemanticSearchFailure::Fatal { .. } => None,
            };
            assert_eq!(actual_code.as_deref(), expected_code);
        }
    }

    /// Write a fake index python answering the canonical `search-multi`
    /// action with `payload`, failing the legacy per-kind semantic actions,
    /// and accepting repair/index actions (SPEC #3170 T-944/T-945).
    #[cfg(unix)]
    fn write_fake_canonical_batch_python(payload: &str, log: &Path) {
        use std::os::unix::fs::PermissionsExt;

        let script = format!(
            "#!/bin/sh\n\
for arg in \"$@\"; do\n\
  if [ \"$arg\" = \"-c\" ]; then exit 0; fi\n\
done\n\
case \"$*\" in\n\
  *\"-m pip\"*) exit 0 ;;\n\
  *\"--action probe\"*) exit 0 ;;\n\
esac\n\
echo \"$@\" >> '{log}'\n\
case \"$*\" in\n\
  *\"--action search-multi\"*)\n\
    printf '%s\\n' '{payload}'\n\
    exit 0\n\
    ;;\n\
  *\"--action search-issues\"*|*\"--action search-specs\"*)\n\
    printf '%s\\n' '{{\"ok\":false,\"error\":\"legacy semantic action used\"}}'\n\
    exit 1\n\
    ;;\n\
  *\"--action index-\"*)\n\
    printf '%s\\n' '{{\"ok\":true}}'\n\
    exit 0\n\
    ;;\n\
esac\n\
printf '%s\\n' '{{\"ok\":false,\"error\":\"unexpected fake python invocation\"}}'\n\
exit 1\n",
            log = log.display(),
            payload = payload,
        );
        let legacy_python = PathBuf::from(std::env::var_os("HOME").expect("HOME"))
            .join(".gwt")
            .join("runtime")
            .join("chroma-venv")
            .join("bin")
            .join("python3");
        let pythons: [PathBuf; 2] = [
            legacy_python,
            gwt_core::runtime::project_index_python_path(),
        ];
        for python in pythons {
            fs::create_dir_all(python.parent().expect("fake python parent"))
                .expect("create fake python dir");
            fs::write(&python, &script).expect("write fake python");
            fs::set_permissions(&python, fs::Permissions::from_mode(0o755))
                .expect("chmod fake python");
        }
    }

    #[cfg(unix)]
    fn runner_invocations_containing(log: &Path, marker: &str) -> Vec<String> {
        fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .filter(|line| line.contains(marker))
            .map(str::to_string)
            .collect()
    }

    #[cfg(unix)]
    #[test]
    fn production_issue_search_uses_canonical_batch_search_and_ranks_hits() {
        // SPEC #3170 T-944/T-945 (FR-096): the production Knowledge Bridge
        // semantic client must consume the canonical batch-search boundary —
        // one search-multi request scoped to `issues` — and never the legacy
        // `search-issues` action. Hits map back to cached rows nearest-first.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let repo = home.path().join("repo");
        init_repo(&repo);

        let cache_root =
            crate::issue_cache::issue_cache_root_for_repo_path(&repo).expect("repo cache root");
        let cache = Cache::new(cache_root);
        cache
            .write_snapshot(&issue_snapshot(
                11,
                "Nearest issue",
                "Semantic body.",
                &["bug"],
                IssueState::Open,
            ))
            .expect("write issue snapshot");
        cache
            .write_snapshot(&issue_snapshot(
                43,
                "Further issue",
                "Semantic body.",
                &["bug"],
                IssueState::Open,
            ))
            .expect("write issue snapshot");

        let runner_log = home.path().join("runner-log.txt");
        write_fake_canonical_batch_python(
            r#"{"ok":true,"scope_results":{"issues":{"issueResults":[{"number":11,"distance":0.05},{"number":43,"distance":0.25}]}}}"#,
            &runner_log,
        );

        let outcome =
            search_knowledge_bridge_outcome(&repo, KnowledgeKind::Issue, "ranking probe", None)
                .expect("canonical semantic search succeeds");

        let numbers: Vec<u64> = outcome
            .view
            .entries
            .iter()
            .map(|entry| entry.number)
            .collect();
        assert_eq!(
            numbers,
            vec![11, 43],
            "semantic hits must land nearest-first: {:?}",
            outcome.view.entries
        );
        assert_eq!(outcome.semantic_retry, None);
        assert!(
            runner_invocations_containing(&runner_log, "--action search-issues").is_empty(),
            "the legacy search-issues action must not be used by this surface (FR-096)"
        );
        let batch = runner_invocations_containing(&runner_log, "--action search-multi");
        assert_eq!(
            batch.len(),
            1,
            "exactly one canonical batch request: {batch:#?}"
        );
        assert!(
            batch[0].contains("--scopes issues"),
            "the Issue surface maps to the canonical issues scope: {}",
            batch[0]
        );
    }

    #[cfg(unix)]
    #[test]
    fn production_spec_search_uses_canonical_batch_search() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let repo = home.path().join("repo");
        init_repo(&repo);

        let cache_root =
            crate::issue_cache::issue_cache_root_for_repo_path(&repo).expect("repo cache root");
        let cache = Cache::new(cache_root);
        cache
            .write_snapshot(&spec_snapshot(22))
            .expect("write spec snapshot");

        let runner_log = home.path().join("runner-log.txt");
        write_fake_canonical_batch_python(
            r#"{"ok":true,"scope_results":{"specs":{"specResults":[{"spec_id":22,"distance":0.1}]}}}"#,
            &runner_log,
        );

        let outcome =
            search_knowledge_bridge_outcome(&repo, KnowledgeKind::Spec, "coverage direction", None)
                .expect("canonical semantic spec search succeeds");

        assert_eq!(outcome.view.entries.len(), 1, "{:?}", outcome.view.entries);
        assert_eq!(outcome.view.entries[0].number, 22);
        assert!(outcome.view.entries[0].is_spec);
        let batch = runner_invocations_containing(&runner_log, "--action search-multi");
        assert_eq!(
            batch.len(),
            1,
            "exactly one canonical batch request: {batch:#?}"
        );
        assert!(
            batch[0].contains("--scopes specs"),
            "the SPEC surface maps to the canonical specs scope: {}",
            batch[0]
        );
        assert!(
            runner_invocations_containing(&runner_log, "--action search-specs").is_empty(),
            "the legacy search-specs action must not be used by this surface (FR-096)"
        );
    }

    fn cache_with_issue_42(home: &Path) -> std::path::PathBuf {
        let repo = home.join("repo");
        init_repo(&repo);
        let cache_root =
            crate::issue_cache::issue_cache_root_for_repo_path(&repo).expect("repo cache root");
        let cache = Cache::new(cache_root);
        cache
            .write_snapshot(&issue_snapshot(
                42,
                "Silent recovery issue",
                "Cache-backed body.",
                &["bug"],
                IssueState::Open,
            ))
            .expect("write issue snapshot");
        repo
    }

    fn serialized_search_outcome_contract(outcome: KnowledgeSearchOutcome) -> String {
        serde_json::to_string(&serde_json::json!({
            "view": outcome.view,
            "semantic_retry": outcome.semantic_retry,
        }))
        .expect("serialize search outcome contract")
    }

    #[test]
    fn legacy_public_client_signature_degrades_without_retry_or_raw_protocol_diagnostic() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let repo = cache_with_issue_42(home.path());
        let sentinel = "legacy-secret-diagnostic C:\\private\\index";

        let outcome = search_knowledge_bridge_outcome_with_client(
            &repo,
            KnowledgeKind::Issue,
            "#42",
            None,
            &LegacyFailingSemanticSearchClient {
                reason: sentinel.to_string(),
            },
        )
        .expect("legacy error silently degrades");
        assert!(outcome.semantic_retry.is_none());
        let serialized = serialized_search_outcome_contract(outcome);
        assert!(!serialized.contains(sentinel), "{serialized}");
    }

    #[test]
    fn typed_failure_matrix_emits_only_allowlisted_retry_metadata() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let repo = cache_with_issue_42(home.path());
        let cases = [
            (
                SemanticSearchFailure::Transient {
                    error_code: "INDEX_NOT_READY".to_string(),
                    retry_after_ms: 5_000,
                    reason: "not-ready-secret".to_string(),
                },
                Some("INDEX_NOT_READY"),
                "not-ready-secret",
            ),
            (
                SemanticSearchFailure::Transient {
                    error_code: "SEARCH_UNAVAILABLE".to_string(),
                    retry_after_ms: 5_000,
                    reason: "unavailable-secret".to_string(),
                },
                Some("SEARCH_UNAVAILABLE"),
                "unavailable-secret",
            ),
            (
                SemanticSearchFailure::Fatal {
                    reason: "search-failed-secret".to_string(),
                },
                None,
                "search-failed-secret",
            ),
            (
                SemanticSearchFailure::Fatal {
                    reason: "malformed-secret".to_string(),
                },
                None,
                "malformed-secret",
            ),
        ];

        for (failure, expected_code, sentinel) in cases {
            let outcome = search_knowledge_bridge_outcome_with_typed_client(
                &repo,
                KnowledgeKind::Issue,
                "#42",
                None,
                &FailingSemanticSearchClient { failure },
            )
            .expect("typed failure silently degrades");
            assert_eq!(
                outcome
                    .semantic_retry
                    .as_ref()
                    .map(|directive| directive.error_code.as_str()),
                expected_code,
            );
            let serialized = serialized_search_outcome_contract(outcome);
            assert!(!serialized.contains(sentinel), "{serialized}");
            assert!(!serialized.contains("reason"), "{serialized}");
        }
    }

    #[test]
    fn transient_semantic_failure_returns_cache_rows_with_retry_directive() {
        // SPEC #3170 AS-17.1 / FR-098: a typed transient semantic failure is
        // a normal completion — cache-backed exact rows stay usable and the
        // optional retry directive carries only code/flag/delay.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let repo = cache_with_issue_42(home.path());

        let outcome = search_knowledge_bridge_outcome_with_typed_client(
            &repo,
            KnowledgeKind::Issue,
            "#42",
            None,
            &FailingSemanticSearchClient {
                failure: SemanticSearchFailure::Transient {
                    error_code: "INDEX_NOT_READY".to_string(),
                    retry_after_ms: 5_000,
                    reason: "issues index is missing".to_string(),
                },
            },
        )
        .expect("a typed transient semantic failure must not abort the completion (FR-098)");

        assert_eq!(outcome.view.entries.len(), 1, "{:?}", outcome.view.entries);
        assert_eq!(outcome.view.entries[0].number, 42);
        assert_eq!(
            outcome.semantic_retry,
            Some(KnowledgeSemanticRetry {
                error_code: "INDEX_NOT_READY".to_string(),
                retryable: true,
                retry_after_ms: 5_000,
            })
        );
        let serialized = serde_json::to_string(&outcome.view).expect("serialize view");
        assert!(
            !serialized.contains("issues index is missing"),
            "raw semantic diagnostics must never cross the UI protocol (FR-098): {serialized}"
        );
    }

    #[test]
    fn unavailable_semantic_failure_returns_cache_rows_with_retry_directive() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let repo = cache_with_issue_42(home.path());

        let outcome = search_knowledge_bridge_outcome_with_typed_client(
            &repo,
            KnowledgeKind::Issue,
            "silent recovery issue",
            None,
            &FailingSemanticSearchClient {
                failure: SemanticSearchFailure::Transient {
                    error_code: "SEARCH_UNAVAILABLE".to_string(),
                    retry_after_ms: 5_000,
                    reason: "run project index search: spawn failed".to_string(),
                },
            },
        )
        .expect("a typed transient semantic failure must not abort the completion (FR-098)");

        assert_eq!(outcome.view.entries.len(), 1, "{:?}", outcome.view.entries);
        assert_eq!(outcome.view.entries[0].number, 42);
        assert_eq!(
            outcome.semantic_retry,
            Some(KnowledgeSemanticRetry {
                error_code: "SEARCH_UNAVAILABLE".to_string(),
                retryable: true,
                retry_after_ms: 5_000,
            })
        );
    }

    #[test]
    fn fatal_semantic_failure_returns_cache_rows_without_directive() {
        // SPEC #3170 AS-17.3 / FR-100: SEARCH_FAILED and legacy untyped
        // failures are silent degradation — a normal local/cache completion
        // without a retry directive, diagnostics backend-only.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let repo = cache_with_issue_42(home.path());

        let outcome = search_knowledge_bridge_outcome_with_typed_client(
            &repo,
            KnowledgeKind::Issue,
            "#42",
            None,
            &FailingSemanticSearchClient {
                failure: SemanticSearchFailure::Fatal {
                    reason: "issues query failed: secret-diagnostic /tmp/x".to_string(),
                },
            },
        )
        .expect("a fatal semantic failure must degrade silently, not abort (FR-100)");

        assert_eq!(outcome.view.entries.len(), 1, "{:?}", outcome.view.entries);
        assert_eq!(outcome.view.entries[0].number, 42);
        assert_eq!(
            outcome.semantic_retry, None,
            "non-retryable failures must not schedule the retry window (FR-100)"
        );
        let serialized = serde_json::to_string(&outcome.view).expect("serialize view");
        assert!(
            !serialized.contains("secret-diagnostic"),
            "raw semantic diagnostics must never cross the UI protocol: {serialized}"
        );
    }

    #[test]
    fn spec_labelled_entries_survive_issue_surface_semantic_search() {
        // SPEC #3170 T-944: the shared Issue surface is the unified Work
        // Item list — semantic search must keep gwt-spec labelled entries.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let repo = home.path().join("repo");
        init_repo(&repo);

        let cache_root =
            crate::issue_cache::issue_cache_root_for_repo_path(&repo).expect("repo cache root");
        let cache = Cache::new(cache_root);
        cache
            .write_snapshot(&issue_snapshot(
                11,
                "Plain issue",
                "Body.",
                &["bug"],
                IssueState::Open,
            ))
            .expect("write issue snapshot");
        cache
            .write_snapshot(&spec_snapshot(22))
            .expect("write spec snapshot");

        let outcome = search_knowledge_bridge_outcome_with_client(
            &repo,
            KnowledgeKind::Issue,
            "semantic work",
            None,
            &FakeSemanticSearchClient {
                hits: vec![
                    SemanticSearchHit {
                        number: 22,
                        distance: Some(0.1),
                    },
                    SemanticSearchHit {
                        number: 11,
                        distance: Some(0.2),
                    },
                ],
            },
        )
        .expect("semantic search succeeds");

        let spec_entry = outcome
            .view
            .entries
            .iter()
            .find(|entry| entry.number == 22)
            .expect("SPEC-labelled entry must stay in the shared Issue surface");
        assert!(spec_entry.is_spec);
        assert!(outcome.view.entries.iter().any(|entry| entry.number == 11));
    }

    #[test]
    fn semantic_issue_search_returns_unified_work_items_and_scores_results() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let repo = home.path().join("repo");
        init_repo(&repo);

        let cache_root =
            crate::issue_cache::issue_cache_root_for_repo_path(&repo).expect("repo cache root");
        let cache = Cache::new(cache_root);
        cache
            .write_snapshot(&issue_snapshot(
                11,
                "Open semantic issue",
                "Need semantic search.",
                &["bug"],
                IssueState::Open,
            ))
            .expect("write open issue");
        cache
            .write_snapshot(&issue_snapshot(
                12,
                "Closed semantic issue",
                "Already fixed.",
                &["bug"],
                IssueState::Closed,
            ))
            .expect("write closed issue");
        cache
            .write_snapshot(&spec_snapshot(22))
            .expect("write spec snapshot");

        let view = search_knowledge_bridge_with_client(
            &repo,
            KnowledgeKind::Issue,
            "semantic search",
            None,
            &FakeSemanticSearchClient {
                hits: vec![
                    SemanticSearchHit {
                        number: 22,
                        distance: Some(0.01),
                    },
                    SemanticSearchHit {
                        number: 12,
                        distance: Some(0.02),
                    },
                    SemanticSearchHit {
                        number: 11,
                        distance: Some(0.2),
                    },
                ],
            },
        )
        .expect("search view");

        assert_eq!(view.entries.len(), 3);
        assert_eq!(view.entries[0].number, 22);
        assert!(view.entries[0].is_spec);
        assert_eq!(view.entries[0].state, "open");
        assert_eq!(view.entries[0].match_score, Some(99));
        assert_eq!(view.entries[1].number, 12);
        assert!(!view.entries[1].is_spec);
        assert_eq!(view.entries[1].state, "closed");
        assert_eq!(view.entries[1].match_score, Some(98));
        assert_eq!(view.entries[2].number, 11);
        assert!(!view.entries[2].is_spec);
        assert_eq!(view.entries[2].state, "open");
        assert_eq!(view.entries[2].match_score, Some(80));
        assert_eq!(view.selected_number, Some(22));
        assert!(
            view.detail.is_none(),
            "search must not generate preview detail"
        );
    }

    #[test]
    fn semantic_issue_search_reads_cache_without_stale_remote_sync() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let repo = home.path().join("repo");
        init_repo(&repo);

        let cache_root =
            crate::issue_cache::issue_cache_root_for_repo_path(&repo).expect("repo cache root");
        let cache = Cache::new(cache_root);
        cache
            .write_snapshot(&issue_snapshot(
                11,
                "Open semantic issue",
                "Need semantic search.",
                &["bug"],
                IssueState::Open,
            ))
            .expect("write issue");

        let marker = home.path().join("gh-was-called");
        let fake_gh = home.path().join("fake-gh");
        fs::write(
            &fake_gh,
            format!("#!/bin/sh\ntouch '{}'\nexit 1\n", marker.display()),
        )
        .expect("write fake gh");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&fake_gh, fs::Permissions::from_mode(0o755))
                .expect("chmod fake gh");
        }
        let _gh = ScopedEnvVar::set("GWT_TEST_GH", &fake_gh);

        let view = search_knowledge_bridge_with_client(
            &repo,
            KnowledgeKind::Issue,
            "semantic search",
            None,
            &FakeSemanticSearchClient {
                hits: vec![SemanticSearchHit {
                    number: 11,
                    distance: Some(0.1),
                }],
            },
        )
        .expect("search view");

        assert_eq!(view.entries.len(), 1);
        assert!(
            !marker.exists(),
            "interactive semantic search must not invoke stale remote cache sync"
        );
    }

    #[cfg(unix)]
    #[test]
    fn runner_semantic_issue_search_uses_child_bare_repo_for_workspace_home() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let workspace_home = home.path().join("workspace");
        let bare_repo = init_workspace_home_with_child_bare(&workspace_home);
        let expected_cwd = dunce::canonicalize(&bare_repo).expect("canonical bare repo");
        let cwd_log = home.path().join("runner-cwd.log");
        let project_root_log = home.path().join("runner-project-root.log");
        write_fake_project_index_python_requiring_cwd(&expected_cwd, &cwd_log, &project_root_log);

        let cache_root = crate::issue_cache::issue_cache_root_for_repo_path(&workspace_home)
            .expect("workspace home cache root");
        let cache = Cache::new(cache_root);
        cache
            .write_snapshot(&issue_snapshot(
                43,
                "Workspace semantic issue",
                "Search should run from the child bare repo.",
                &["bug"],
                IssueState::Open,
            ))
            .expect("write issue");

        let view = search_knowledge_bridge(
            &workspace_home,
            KnowledgeKind::Issue,
            "workspace semantic",
            None,
        )
        .expect("workspace home semantic search should succeed");

        assert_eq!(view.entries.len(), 1);
        assert_eq!(view.entries[0].number, 43);
        assert_eq!(
            fs::read_to_string(&cwd_log).expect("read cwd log").trim(),
            expected_cwd.display().to_string()
        );
        assert_eq!(
            fs::read_to_string(&project_root_log)
                .expect("read project root log")
                .trim(),
            expected_cwd.display().to_string()
        );
    }

    #[test]
    fn load_knowledge_bridge_reads_local_cache_without_stale_remote_sync() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let repo = home.path().join("repo");
        init_repo(&repo);

        let cache_root =
            crate::issue_cache::issue_cache_root_for_repo_path(&repo).expect("repo cache root");
        let cache = Cache::new(cache_root);
        cache
            .write_snapshot(&issue_snapshot(
                11,
                "Open cache issue",
                "Opening the bridge should read this cached entry immediately.",
                &["bug"],
                IssueState::Open,
            ))
            .expect("write issue");

        let marker = home.path().join("gh-was-called");
        let fake_gh = home.path().join("fake-gh");
        fs::write(
            &fake_gh,
            format!("#!/bin/sh\ntouch '{}'\nexit 1\n", marker.display()),
        )
        .expect("write fake gh");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&fake_gh, fs::Permissions::from_mode(0o755))
                .expect("chmod fake gh");
        }
        let _gh = ScopedEnvVar::set("GWT_TEST_GH", &fake_gh);

        let view = load_knowledge_bridge(&repo, KnowledgeKind::Issue, Some(11), false)
            .expect("issue bridge");

        assert_eq!(view.entries.len(), 1);
        assert_eq!(view.selected_number, Some(11));
        assert!(
            !marker.exists(),
            "opening a knowledge bridge must not invoke stale remote cache sync"
        );
    }

    #[test]
    fn semantic_spec_search_uses_unified_work_items_and_removes_duplicates() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let repo = home.path().join("repo");
        init_repo(&repo);

        let cache_root =
            crate::issue_cache::issue_cache_root_for_repo_path(&repo).expect("repo cache root");
        let cache = Cache::new(cache_root);
        cache
            .write_snapshot(&issue_snapshot(
                11,
                "Plain issue",
                "Not a spec.",
                &["bug"],
                IssueState::Open,
            ))
            .expect("write issue");
        cache
            .write_snapshot(&spec_snapshot(22))
            .expect("write spec");

        let view = search_knowledge_bridge_with_client(
            &repo,
            KnowledgeKind::Spec,
            "#22",
            None,
            &FakeSemanticSearchClient {
                hits: vec![
                    SemanticSearchHit {
                        number: 11,
                        distance: Some(0.01),
                    },
                    SemanticSearchHit {
                        number: 22,
                        distance: Some(0.18),
                    },
                    SemanticSearchHit {
                        number: 22,
                        distance: Some(0.2),
                    },
                ],
            },
        )
        .expect("search view");

        assert_eq!(view.entries.len(), 2);
        assert_eq!(view.entries[0].number, 22);
        assert!(view.entries[0].is_spec);
        assert_eq!(view.entries[0].match_score, Some(100));
        assert_eq!(view.entries[1].number, 11);
        assert!(!view.entries[1].is_spec);
        assert_eq!(view.entries[1].match_score, Some(99));
        assert_eq!(view.selected_number, Some(22));
        assert!(
            view.detail.is_none(),
            "search must not generate preview detail"
        );
    }

    #[test]
    fn extract_phase_recognizes_canonical_phase_labels() {
        let cases = [
            ("phase/draft", "draft"),
            ("phase/planning", "planning"),
            ("phase/implementation", "implementation"),
            ("phase/review", "review"),
            ("phase/done", "done"),
        ];
        for (label, expected) in cases {
            let extracted = extract_phase(&[label.to_string()]);
            assert_eq!(
                extracted.phase.as_deref(),
                Some(expected),
                "label={}",
                label
            );
            assert!(!extracted.has_unknown_phase, "label={}", label);
            assert!(!extracted.is_spec, "label={}", label);
        }
    }

    #[test]
    fn extract_phase_returns_none_when_no_phase_labels() {
        let extracted = extract_phase(&["bug".to_string(), "documentation".to_string()]);
        assert!(extracted.phase.is_none());
        assert!(!extracted.has_unknown_phase);
        assert!(!extracted.is_spec);
    }

    #[test]
    fn extract_phase_flags_unknown_phase_label_as_warning() {
        let extracted = extract_phase(&["phase/legacy".to_string()]);
        assert!(extracted.phase.is_none());
        assert!(extracted.has_unknown_phase);
        assert!(!extracted.is_spec);
    }

    #[test]
    fn extract_phase_detects_gwt_spec_label() {
        let extracted = extract_phase(&["gwt-spec".to_string(), "phase/planning".to_string()]);
        assert_eq!(extracted.phase.as_deref(), Some("planning"));
        assert!(!extracted.has_unknown_phase);
        assert!(extracted.is_spec);
    }

    #[test]
    fn extract_phase_detects_gwt_spec_label_case_insensitively() {
        let extracted = extract_phase(&["GWT-SPEC".to_string(), "phase/planning".to_string()]);
        assert_eq!(extracted.phase.as_deref(), Some("planning"));
        assert!(!extracted.has_unknown_phase);
        assert!(extracted.is_spec);
    }

    #[test]
    fn extract_phase_keeps_first_canonical_when_multiple_phase_labels() {
        let extracted = extract_phase(&[
            "phase/draft".to_string(),
            "phase/implementation".to_string(),
        ]);
        // first canonical wins; second triggers unknown flag because two
        // canonical labels at once is malformed input
        assert_eq!(extracted.phase.as_deref(), Some("draft"));
        assert!(extracted.has_unknown_phase);
    }

    // SPEC-2017 T-027 — phase write-back orchestration coverage. The
    // tests use `update_knowledge_phase_with_label_writer` to inject a
    // closure that captures (and optionally fails) the gh CLI call so
    // we don't need a live `gh` binary on the test runner.

    #[test]
    fn issue_7729_autonomous_target_toggles_only_the_opt_in_label() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let repo = home.path().join("repo");
        init_repo(&repo);
        let cache_root =
            crate::issue_cache::issue_cache_root_for_repo_path(&repo).expect("cache root");
        Cache::new(cache_root)
            .write_snapshot(&issue_snapshot(
                7729,
                "Issue",
                "Body",
                &["bug", "phase/draft"],
                IssueState::Open,
            ))
            .expect("write snapshot");
        let writes: std::cell::RefCell<Vec<(Vec<String>, Vec<String>)>> = Default::default();
        let record = |add: &[String], remove: &[String]| {
            writes.borrow_mut().push((add.to_vec(), remove.to_vec()));
            Ok(())
        };

        let included = set_knowledge_autonomous_target_with_label_writer(&repo, 7729, true, record)
            .expect("include");
        assert_eq!(included.labels, ["bug", "phase/draft", "auto-merge"]);
        assert!(included.autonomous_target);
        assert_eq!(included.autonomous_target_label, "auto-merge");
        // Already included: nothing is written again.
        set_knowledge_autonomous_target_with_label_writer(&repo, 7729, true, record)
            .expect("include twice");
        let excluded =
            set_knowledge_autonomous_target_with_label_writer(&repo, 7729, false, record)
                .expect("exclude");
        assert_eq!(excluded.labels, ["bug", "phase/draft"]);
        assert!(!excluded.autonomous_target);

        assert_eq!(
            writes.into_inner(),
            vec![
                (vec!["auto-merge".to_string()], Vec::new()),
                (Vec::new(), vec!["auto-merge".to_string()]),
            ]
        );
    }

    #[test]
    fn update_knowledge_phase_replaces_existing_phase_label() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let repo = home.path().join("repo");
        init_repo(&repo);
        let cache_root =
            crate::issue_cache::issue_cache_root_for_repo_path(&repo).expect("cache root");
        Cache::new(cache_root)
            .write_snapshot(&issue_snapshot(
                100,
                "Coverage spec",
                "Body",
                &["gwt-spec", "phase/draft"],
                IssueState::Open,
            ))
            .expect("write snapshot");

        let captured: std::cell::RefCell<Option<(Vec<String>, Vec<String>)>> =
            std::cell::RefCell::new(None);
        let result = update_knowledge_phase_with_label_writer(
            &repo,
            100,
            Some("implementation"),
            |add, remove| {
                *captured.borrow_mut() = Some((add.to_vec(), remove.to_vec()));
                Ok(())
            },
        )
        .expect("update phase");
        let snapshot = captured.into_inner().expect("label writer called");
        assert_eq!(snapshot.0, vec!["phase/implementation".to_string()]);
        assert_eq!(snapshot.1, vec!["phase/draft".to_string()]);
        assert_eq!(result.phase.as_deref(), Some("implementation"));
        assert!(result.is_spec);
        assert!(!result.has_unknown_phase);
    }

    #[test]
    fn update_knowledge_phase_to_backlog_removes_every_phase_label() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let repo = home.path().join("repo");
        init_repo(&repo);
        let cache_root =
            crate::issue_cache::issue_cache_root_for_repo_path(&repo).expect("cache root");
        Cache::new(cache_root)
            .write_snapshot(&issue_snapshot(
                200,
                "Spec to backlog",
                "Body",
                &["gwt-spec", "phase/review"],
                IssueState::Open,
            ))
            .expect("write snapshot");

        let captured: std::cell::RefCell<Option<(Vec<String>, Vec<String>)>> =
            std::cell::RefCell::new(None);
        let result = update_knowledge_phase_with_label_writer(&repo, 200, None, |add, remove| {
            *captured.borrow_mut() = Some((add.to_vec(), remove.to_vec()));
            Ok(())
        })
        .expect("update phase");
        let snapshot = captured.into_inner().expect("label writer called");
        assert!(
            snapshot.0.is_empty(),
            "Backlog drop must not add any phase label"
        );
        assert_eq!(snapshot.1, vec!["phase/review".to_string()]);
        assert!(result.phase.is_none());
    }

    #[test]
    fn update_knowledge_phase_rejects_unknown_target() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let repo = home.path().join("repo");
        let result = update_knowledge_phase_with_label_writer(
            &repo,
            999,
            Some("legacy"),
            |_add, _remove| panic!("label writer must not be invoked"),
        );
        let err = result.expect_err("unknown phase target should error");
        assert!(err.contains("unknown phase"), "got: {err}");
    }

    #[test]
    fn update_knowledge_phase_propagates_label_writer_failure() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let repo = home.path().join("repo");
        init_repo(&repo);
        let cache_root =
            crate::issue_cache::issue_cache_root_for_repo_path(&repo).expect("cache root");
        Cache::new(cache_root)
            .write_snapshot(&issue_snapshot(
                300,
                "Failing spec",
                "Body",
                &["gwt-spec", "phase/draft"],
                IssueState::Open,
            ))
            .expect("write snapshot");

        let result = update_knowledge_phase_with_label_writer(
            &repo,
            300,
            Some("planning"),
            |_add, _remove| Err("gh issue edit #300: 422 Unprocessable Entity".to_string()),
        );
        let err = result.expect_err("label writer failure must surface");
        assert!(err.contains("422"), "got: {err}");
        // Cache must NOT be updated when the GitHub call failed —
        // otherwise the local cache drifts away from the source of truth.
        let cache_root =
            crate::issue_cache::issue_cache_root_for_repo_path(&repo).expect("cache root");
        let entry = Cache::new(cache_root)
            .load_entry(gwt_github::IssueNumber(300))
            .expect("entry exists");
        assert_eq!(
            entry.snapshot.labels,
            vec!["gwt-spec".to_string(), "phase/draft".to_string()],
            "labels must remain unchanged after writer failure",
        );
    }

    #[test]
    fn update_knowledge_phase_reports_missing_cache_entry() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("tempdir");
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let repo = home.path().join("repo");
        init_repo(&repo);
        let result =
            update_knowledge_phase_with_label_writer(&repo, 404, Some("draft"), |_add, _remove| {
                panic!("label writer must not run when cache miss")
            });
        let err = result.expect_err("missing cache entry must error");
        assert!(err.contains("not in local cache"), "got: {err}");
    }

    #[test]
    fn semantic_failure_from_index_error_maps_retryable_and_fatal_outcomes() {
        // SPEC #3170 FR-097/FR-100: typed retryable canonical outcomes carry
        // the retry directive contract; SEARCH_FAILED and untyped errors are
        // silent fatal degradation.
        let not_ready = semantic_failure_from_index_error(
            crate::index_search::IndexSearchAttemptError::Public(
                crate::index_search::IndexSearchError::NotReady(
                    crate::index_search::IndexSearchNotReady {
                        reason: "issues index is missing".to_string(),
                        affected_scopes: vec!["issues".to_string()],
                        waited_ms: 0,
                        retry_after_ms: 5_000,
                        rebuild_in_progress: false,
                        rebuilding_scopes: Vec::new(),
                    },
                ),
            ),
        );
        assert_eq!(
            not_ready,
            SemanticSearchFailure::Transient {
                error_code: "INDEX_NOT_READY".to_string(),
                retry_after_ms: 5_000,
                reason: "index not ready for scopes [issues] after 0 ms: \
                         issues index is missing (retry in 5000 ms)"
                    .to_string(),
            }
        );

        let unavailable = semantic_failure_from_index_error(
            crate::index_search::IndexSearchAttemptError::Unavailable(
                crate::index_search::IndexSearchUnavailable {
                    reason: "run project index search: spawn failed".to_string(),
                    retry_after_ms: 5_000,
                    holder: None,
                },
            ),
        );
        assert!(matches!(
            unavailable,
            SemanticSearchFailure::Transient { ref error_code, retry_after_ms: 5_000, .. }
                if error_code == "SEARCH_UNAVAILABLE"
        ));

        let failed = semantic_failure_from_index_error(
            crate::index_search::IndexSearchAttemptError::Public(
                crate::index_search::IndexSearchError::SearchFailed(
                    crate::index_search::IndexSearchFailed {
                        reason: "issues query failed: bad hnsw segment".to_string(),
                        affected_scopes: vec!["issues".to_string()],
                    },
                ),
            ),
        );
        assert!(matches!(failed, SemanticSearchFailure::Fatal { .. }));

        let other = semantic_failure_from_index_error(
            crate::index_search::IndexSearchAttemptError::Public(
                crate::index_search::IndexSearchError::Other("legacy untyped".to_string()),
            ),
        );
        assert!(matches!(other, SemanticSearchFailure::Fatal { .. }));
    }
}
