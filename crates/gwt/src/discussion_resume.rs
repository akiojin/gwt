use std::{
    io,
    path::{Path, PathBuf},
};

use gwt_agent::PendingDiscussionResume;

pub const DISCUSSION_RELATIVE_PATH: &str = ".gwt/discussion.md";
/// Entry-level metadata field that records which agent session opened the
/// discussion entry (Issue #3465). Written by `discussion.update`.
pub const ORIGIN_SESSION_FIELD: &str = "Origin Session";
/// The agent CLI's own ID of the conversation that opened the entry.
pub const ORIGIN_CONVERSATION_FIELD: &str = "Origin Conversation";
pub const CANONICAL_DISCUSSIONS_DISPLAY_PATH: &str = ".gwt/work/discussions.md";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiscussionSource {
    Canonical,
    Legacy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DiscussionDocument {
    path: PathBuf,
    content: String,
    source: DiscussionSource,
}

/// Every session of the project shares the log, so a crash while writing must
/// leave either the old one or the new one.
pub(crate) fn write_discussions(path: &Path, content: &str) -> io::Result<()> {
    gwt_core::atomic_file::write_atomic(path, content.as_bytes())
}

pub fn load_pending_resume(worktree: &Path) -> io::Result<Option<PendingDiscussionResume>> {
    for document in read_discussion_documents(worktree, None)? {
        let proposals = parse_document_proposals(&document, None);
        if let Some(pending) = select_pending_resume(&proposals) {
            return Ok(Some(pending));
        }
    }
    Ok(None)
}

#[cfg(test)]
pub fn park_pending_resume(worktree: &Path, pending: &PendingDiscussionResume) -> io::Result<bool> {
    crate::work_notes::with_work_notes_lock(worktree, || {
        let Some(document) = read_mutable_discussion_document(worktree)? else {
            return Ok(false);
        };
        let proposals = parse_document_proposals(&document, None);
        let Some(target) = proposals.into_iter().find(|proposal| {
            proposal.status == ProposalStatus::Active
                && proposal.label == pending.proposal_label
                && proposal.title == pending.proposal_title
        }) else {
            return Ok(false);
        };

        let mut lines: Vec<String> = document.content.lines().map(str::to_string).collect();
        if let Some(line) = lines.get_mut(target.header_line_index) {
            *line = line.replacen("[active]", "[parked]", 1);
        }
        let rewritten = lines.join("\n");
        let final_content = if document.content.ends_with('\n') {
            format!("{rewritten}\n")
        } else {
            rewritten
        };
        write_discussions(&document.path, &final_content)?;
        Ok(true)
    })
}

/// Explicit historical target. An absent origin matches only unattributed
/// entries; it never acts as a wildcard for another session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalTarget {
    pub title: String,
    pub origin_session: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalStatusUpdate {
    pub label: String,
    pub title: String,
    pub origin_session: Option<String>,
}

/// Select, authorize, validate and update exactly one active proposal under
/// the same lock. Rejections do not import or rewrite discussion documents.
pub fn set_proposal_status_by_label(
    worktree: &Path,
    label: &str,
    new_status: &str,
    current_session: Option<&str>,
    explicit_target: Option<&ProposalTarget>,
) -> io::Result<Option<ProposalStatusUpdate>> {
    crate::work_notes::with_work_notes_lock(worktree, || {
        let Some(document) = read_status_discussion_document(worktree)? else {
            return Ok(None);
        };
        let candidates: Vec<_> = parse_document_proposals(&document, None)
            .into_iter()
            .filter(|p| p.status == ProposalStatus::Active && p.label.eq_ignore_ascii_case(label))
            .map(|proposal| {
                let origin = proposal_origin_session(&document.content, proposal.header_line_index);
                (proposal, origin)
            })
            .filter(|(proposal, origin)| {
                explicit_target.is_none_or(|target| {
                    proposal.title == target.title && *origin == target.origin_session
                })
            })
            .collect();
        // Issue #5075: copies of one proposal (same title and origin) left by
        // older `discussion.update` runs are one target, not an ambiguity.
        let distinct_targets = candidates
            .iter()
            .map(|(proposal, origin)| (proposal.title.as_str(), origin.as_deref()))
            .collect::<std::collections::HashSet<_>>();
        if distinct_targets.len() > 1 {
            let details = candidates
                .iter()
                .map(|(proposal, origin)| {
                    format!(
                        "line {}: {} - {}; Origin Session: {}",
                        proposal.header_line_index + 1,
                        proposal.label,
                        proposal.title,
                        origin.as_deref().unwrap_or("unknown")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("ambiguous proposal {label}; specify title and origin_session:\n{details}"),
            ));
        }
        let header_lines: Vec<usize> = candidates
            .iter()
            .map(|(proposal, _)| proposal.header_line_index)
            .collect();
        let gate_passing = candidates
            .iter()
            .position(|(proposal, _)| evidence_gate_blocker(proposal).is_none())
            .unwrap_or(0);
        let Some((target, origin)) = candidates.into_iter().nth(gate_passing) else {
            return Ok(None);
        };
        if explicit_target.is_none()
            && (origin.is_none()
                || origin.as_deref() != current_session.map(str::trim).filter(|id| !id.is_empty()))
        {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, format!(
                "{} - {} belongs to Origin Session: {}; current Session: {}. Historical records require explicit title and origin_session (omit origin_session only for unattributed records)",
                target.label, target.title, origin.as_deref().unwrap_or("unknown"),
                current_session.unwrap_or("unknown")
            )));
        }
        if new_status == "chosen" {
            if let Some(reason) = evidence_gate_blocker(&target) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "cannot resolve {} - {}; Evidence Gate incomplete: {reason}",
                        target.label, target.title
                    ),
                ));
            }
        }

        let mut lines: Vec<String> = document.content.lines().map(str::to_string).collect();
        for index in header_lines {
            if let Some(line) = lines.get_mut(index) {
                if let Some(rewritten) = replace_trailing_status_tag(line, new_status) {
                    *line = rewritten;
                }
            }
        }
        let rewritten = lines.join("\n");
        let final_content = if document.content.ends_with('\n') {
            format!("{rewritten}\n")
        } else {
            rewritten
        };
        crate::work_notes::migrate_discussions_into_home(worktree)?;
        if let Some(parent) = document.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        write_discussions(&document.path, &final_content)?;
        Ok(Some(ProposalStatusUpdate {
            label: target.label,
            title: target.title,
            origin_session: origin,
        }))
    })
}

/// The proposal this session may rewrite. Every session of the project shares
/// the log and labels repeat across entries, so another session's proposal is
/// refused rather than taken for this one's. As in [`load_pending_goal`],
/// entries that name no session, and callers without one, are not held back.
fn writable_proposal(
    document: &DiscussionDocument,
    label: &str,
    current_session: Option<&str>,
    eligible: impl Fn(&ParsedProposal) -> bool,
    waiting: impl Fn(&ParsedProposal) -> bool,
) -> io::Result<Option<ParsedProposal>> {
    let current = current_session.map(str::trim).filter(|id| !id.is_empty());
    let mut candidates: Vec<_> = parse_document_proposals(document, None)
        .into_iter()
        .filter(|proposal| proposal.label.eq_ignore_ascii_case(label) && eligible(proposal))
        .map(|proposal| {
            let origin = proposal_origin_session(&document.content, proposal.header_line_index);
            (proposal, origin)
        })
        .collect();
    if let Some(current) = current {
        let owner = candidates.first().and_then(|(_, origin)| origin.clone());
        candidates.retain(|(_, origin)| {
            origin
                .as_deref()
                .is_none_or(|origin| session_took_over(current, origin))
        });
        if let (true, Some(owner)) = (candidates.is_empty(), owner) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{label} belongs to Origin Session: {owner}; current Session: {current}. \
                     Only the session that recorded it can change it"
                ),
            ));
        }
    }
    // The one that is waiting comes first, since that is the one the gates
    // name; then this session's own before an entry that names no session.
    Ok(candidates
        .into_iter()
        .min_by_key(|(proposal, origin)| (!waiting(proposal), origin.as_deref() != current))
        .map(|(proposal, _)| proposal))
}

/// Whether `current` is the session `origin`, or carries its conversation on:
/// a restart, a resume and a change of account each make a new session.
fn session_took_over(current: &str, origin: &str) -> bool {
    current == origin
        || gwt_agent::session_continues(&gwt_core::paths::gwt_sessions_dir(), current, origin)
}

fn proposal_origin_session(content: &str, header_line_index: usize) -> Option<String> {
    proposal_entry_field(content, header_line_index, ORIGIN_SESSION_FIELD)
}

fn proposal_entry_field(content: &str, header_line_index: usize, field: &str) -> Option<String> {
    let lines: Vec<_> = content.lines().collect();
    let start = discussion_entry_heading_indices(&lines)
        .into_iter()
        .take_while(|index| *index < header_line_index)
        .last()?;
    entry_field(&lines[start..header_line_index], field)
}

/// Build the prospective home document without importing legacy sources.
/// Selection must succeed before the first discussion-file write occurs.
fn read_status_discussion_document(worktree: &Path) -> io::Result<Option<DiscussionDocument>> {
    let canonical = canonical_discussions_path(worktree);
    let tasks = worktree.join("tasks/discussions.md");
    let source = if canonical.exists() {
        Some(canonical)
    } else if tasks.exists() {
        Some(tasks)
    } else {
        None
    };
    let legacy = worktree.join(DISCUSSION_RELATIVE_PATH);
    let mut content = match source {
        Some(path) => std::fs::read_to_string(path)?,
        None if legacy.exists() => {
            canonicalize_legacy_discussion_content(&std::fs::read_to_string(&legacy)?)
        }
        None => return Ok(None),
    };
    if canonical_allows_legacy_fallback(&content, None) && legacy.exists() {
        content =
            append_legacy_discussion_to_canonical(&content, &std::fs::read_to_string(legacy)?);
    }
    Ok(Some(DiscussionDocument {
        path: gwt_core::paths::gwt_work_notes_discussions_path(worktree),
        content,
        source: DiscussionSource::Canonical,
    }))
}

/// Rewrite only the terminal `[status]` tag on a `### Proposal ...` header
/// line. Mirrors the `rsplit_once('[')` parse contract used by
/// [`parse_proposals`] so titles that happen to contain a literal
/// `"[active]"` substring do not fool the replacement.
pub(crate) fn replace_trailing_status_tag(line: &str, new_status: &str) -> Option<String> {
    // Find the rightmost `[` and its matching `]` on the same line,
    // ignoring anything that appears before them (including a proposal
    // title that spuriously contains `[active]`).
    let trimmed_end = line.trim_end();
    if !trimmed_end.ends_with(']') {
        return None;
    }
    let last_open = trimmed_end.rfind('[')?;
    let trailing_whitespace_len = line.len() - trimmed_end.len();
    let prefix = &line[..last_open];
    let trailing = &line[line.len() - trailing_whitespace_len..];
    Some(format!("{prefix}[{new_status}]{trailing}"))
}

/// Clear the `Next Question:` line of the named `[active]` proposal.
/// Returns `Ok(true)` when the proposal was found and modified.
pub fn clear_proposal_next_question(
    worktree: &Path,
    label: &str,
    current_session: Option<&str>,
) -> io::Result<bool> {
    crate::work_notes::with_work_notes_lock(worktree, || {
        let Some(document) = read_mutable_discussion_document(worktree)? else {
            return Ok(false);
        };
        let Some(target) = writable_proposal(
            &document,
            label,
            current_session,
            |proposal| proposal.status == ProposalStatus::Active,
            |proposal| proposal.next_question.is_some(),
        )?
        else {
            return Ok(false);
        };

        let mut lines: Vec<String> = document.content.lines().map(str::to_string).collect();
        let start = target.header_line_index + 1;
        let mut modified = false;
        for line in lines.iter_mut().skip(start) {
            if line.trim_start().starts_with("### Proposal ") {
                break;
            }
            let leading_trim = line.trim_start();
            if leading_trim.starts_with("- Next Question:") {
                let indent_len = line.len() - leading_trim.len();
                let indent: String = line.chars().take(indent_len).collect();
                *line = format!("{indent}- Next Question:");
                modified = true;
                break;
            }
        }
        if !modified {
            return Ok(false);
        }
        let rewritten = lines.join("\n");
        let final_content = if document.content.ends_with('\n') {
            format!("{rewritten}\n")
        } else {
            rewritten
        };
        write_discussions(&document.path, &final_content)?;
        Ok(true)
    })
}

#[cfg(test)]
pub fn build_resume_prompt(pending: &PendingDiscussionResume) -> String {
    let next_question = pending
        .next_question
        .as_deref()
        .filter(|question| !question.trim().is_empty())
        .map(|question| format!("\nNext question: {question}"))
        .unwrap_or_default();
    format!(
        "Use gwt-discussion to resume the unfinished discussion from the work-notes discussion log.\nFocus on {} - {}.{}\nContinue the discussion before returning an Action Bundle.\n",
        pending.proposal_label, pending.proposal_title, next_question
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProposalStatus {
    Active,
    Parked,
    Rejected,
    Chosen,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedProposal {
    pub(crate) header_line_index: usize,
    pub(crate) label: String,
    pub(crate) title: String,
    pub(crate) status: ProposalStatus,
    pub(crate) next_question: Option<String>,
    pub(crate) fields: Vec<(String, Option<String>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingDiscussionGoal {
    pub proposal_label: String,
    pub proposal_title: String,
    pub condition: String,
}

pub fn parse_proposals(content: &str) -> Vec<ParsedProposal> {
    let mut proposals: Vec<ParsedProposal> = Vec::new();

    for (index, raw_line) in content.lines().enumerate() {
        let trimmed = raw_line.trim();
        if !trimmed.starts_with("### Proposal ") {
            if let Some(current) = proposals.last_mut() {
                if let Some(question) = parse_field_value(trimmed, "Next Question") {
                    current.next_question = question;
                }
                if let Some((field, value)) = parse_any_field_value(trimmed) {
                    current.fields.push((field, value));
                }
            }
            continue;
        }

        let Some((header, status)) = trimmed.rsplit_once('[') else {
            continue;
        };
        let status = status.trim_end_matches(']').trim();
        let Some(header) = header.trim().strip_prefix("### ") else {
            continue;
        };
        let Some((label, title)) = header.split_once(" - ") else {
            continue;
        };

        proposals.push(ParsedProposal {
            header_line_index: index,
            label: label.trim().to_string(),
            title: title.trim().to_string(),
            status: parse_status(status),
            next_question: None,
            fields: Vec::new(),
        });
    }

    proposals
}

fn read_discussion_documents(
    worktree: &Path,
    current_session_id: Option<&str>,
) -> io::Result<Vec<DiscussionDocument>> {
    let mut documents = Vec::new();
    let canonical_path = canonical_discussions_path(worktree);
    let should_read_legacy = if canonical_path.exists() {
        let content = std::fs::read_to_string(&canonical_path)?;
        let should_read_legacy = canonical_allows_legacy_fallback(&content, current_session_id);
        documents.push(DiscussionDocument {
            content,
            path: canonical_path,
            source: DiscussionSource::Canonical,
        });
        should_read_legacy
    } else {
        true
    };

    let legacy_path = worktree.join(DISCUSSION_RELATIVE_PATH);
    if should_read_legacy && legacy_path.exists() {
        documents.push(DiscussionDocument {
            content: std::fs::read_to_string(&legacy_path)?,
            path: legacy_path,
            source: DiscussionSource::Legacy,
        });
    }

    Ok(documents)
}

fn canonical_allows_legacy_fallback(content: &str, current_session_id: Option<&str>) -> bool {
    let lines = content.lines().collect::<Vec<_>>();
    let headings = discussion_entry_heading_indices(&lines);
    if headings.is_empty() {
        return parse_proposals(content).is_empty();
    }
    active_discussion_entry_ranges_from_headings(&lines, &headings, current_session_id).is_empty()
}

fn read_mutable_discussion_document(worktree: &Path) -> io::Result<Option<DiscussionDocument>> {
    // SPEC-3214 (FR-007): mutations always target the machine-local home
    // work-notes file. Import the git-tracked repo-local log first (copy —
    // the repo-local file stays intact) so pre-migration content survives.
    crate::work_notes::migrate_discussions_into_home(worktree)?;
    let canonical_path = gwt_core::paths::gwt_work_notes_discussions_path(worktree);
    if canonical_path.exists() {
        let mut content = std::fs::read_to_string(&canonical_path)?;
        let legacy_path = worktree.join(DISCUSSION_RELATIVE_PATH);
        if canonical_allows_legacy_fallback(&content, None) && legacy_path.exists() {
            let legacy_content = std::fs::read_to_string(&legacy_path)?;
            content = append_legacy_discussion_to_canonical(&content, &legacy_content);
            write_discussions(&canonical_path, &content)?;
        }
        return Ok(Some(DiscussionDocument {
            content,
            path: canonical_path,
            source: DiscussionSource::Canonical,
        }));
    }

    let legacy_path = worktree.join(DISCUSSION_RELATIVE_PATH);
    if !legacy_path.exists() {
        return Ok(None);
    }

    let legacy_content = std::fs::read_to_string(&legacy_path)?;
    let content = canonicalize_legacy_discussion_content(&legacy_content);
    if let Some(parent) = canonical_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    write_discussions(&canonical_path, &content)?;
    Ok(Some(DiscussionDocument {
        path: canonical_path,
        content,
        source: DiscussionSource::Canonical,
    }))
}

/// SPEC-3214 (FR-007): the canonical discussion log is the machine-local
/// home work-notes file. Until the first home write migrates it, the legacy
/// git-tracked repo-local `.gwt/work/discussions.md` remains readable as a
/// fallback, so pre-migration worktrees keep resuming their discussions.
fn canonical_discussions_path(worktree: &Path) -> PathBuf {
    gwt_core::paths::resolve_work_notes_discussions_read_path(worktree)
}

fn canonicalize_legacy_discussion_content(content: &str) -> String {
    format!(
        "# Discussions\n\n{}\n",
        canonicalize_legacy_discussion_entry(content)
    )
}

fn append_legacy_discussion_to_canonical(canonical_content: &str, legacy_content: &str) -> String {
    let canonical_content = canonical_content.trim_end();
    if canonical_content.is_empty() {
        return canonicalize_legacy_discussion_content(legacy_content);
    }
    format!(
        "{}\n\n{}\n",
        canonical_content,
        canonicalize_legacy_discussion_entry(legacy_content)
    )
}

fn canonicalize_legacy_discussion_entry(content: &str) -> String {
    format!(
        "## Legacy gwt-discussion state\n\n\
         Status: active\n\n\
         Summary:\n\
         Migrated from legacy .gwt/discussion.md.\n\n\
         {}",
        content.trim_end()
    )
}

fn parse_document_proposals(
    document: &DiscussionDocument,
    current_session_id: Option<&str>,
) -> Vec<ParsedProposal> {
    match document.source {
        DiscussionSource::Canonical => {
            parse_active_canonical_proposals(&document.content, current_session_id)
        }
        DiscussionSource::Legacy => parse_proposals(&document.content),
    }
}

fn parse_active_canonical_proposals(
    content: &str,
    current_session_id: Option<&str>,
) -> Vec<ParsedProposal> {
    let proposals = parse_proposals(content);
    let lines = content.lines().collect::<Vec<_>>();
    let headings = discussion_entry_heading_indices(&lines);
    if headings.is_empty() {
        return proposals;
    }
    let active_ranges =
        active_discussion_entry_ranges_from_headings(&lines, &headings, current_session_id);
    if active_ranges.is_empty() {
        return Vec::new();
    }
    proposals
        .into_iter()
        .filter(|proposal| {
            active_ranges.iter().any(|(start, end)| {
                proposal.header_line_index >= *start && proposal.header_line_index < *end
            })
        })
        .collect()
}

/// The date of the entry that an update without a date continues: the newest
/// one of the same title and session that is neither completed nor promoted.
pub(crate) fn open_entry_date(
    content: &str,
    title: &str,
    origin_session: Option<&str>,
) -> Option<String> {
    let lines = content.lines().collect::<Vec<_>>();
    let headings = discussion_entry_heading_indices(&lines);
    headings
        .iter()
        .enumerate()
        .filter_map(|(position, start)| {
            let (date, heading_title) = lines[*start]
                .trim()
                .strip_prefix("## ")?
                .split_once(" — ")?;
            let end = headings.get(position + 1).copied().unwrap_or(lines.len());
            let entry = &lines[*start..end];
            let status = entry_field(entry, "Status")?;
            (heading_title == title
                && gwt_core::timestamp::parse_utc_date(date).is_some()
                && !matches!(status.as_str(), "completed" | "promoted")
                && entry_field(entry, ORIGIN_SESSION_FIELD).as_deref() == origin_session)
                .then_some(date)
        })
        .max()
        .map(str::to_string)
}

fn active_discussion_entry_ranges_from_headings(
    lines: &[&str],
    headings: &[usize],
    current_session_id: Option<&str>,
) -> Vec<(usize, usize)> {
    headings
        .iter()
        .enumerate()
        .filter_map(|(position, start)| {
            let end = headings.get(position + 1).copied().unwrap_or(lines.len());
            let entry = &lines[*start..end];
            (entry_is_active(entry) && entry_belongs_to_session(entry, current_session_id))
                .then_some((*start, end))
        })
        .collect()
}

/// Issue #3465: an entry's goal applies to the caller unless it names an
/// `Origin Session` that differs from the caller's session. Both sides must
/// be known before an entry is skipped, so pre-#3465 entries (no field) and
/// sessions launched outside gwt (no `GWT_SESSION_ID`) keep the previous
/// blocking behaviour.
fn entry_belongs_to_session(lines: &[&str], current_session_id: Option<&str>) -> bool {
    let Some(current) = current_session_id
        .map(str::trim)
        .filter(|id| !id.is_empty())
    else {
        return true;
    };
    let Some(origin) = entry_field(lines, ORIGIN_SESSION_FIELD) else {
        return true;
    };
    session_took_over(current, &origin)
}

/// Read a `Field: value` line from an entry's metadata block. Proposal
/// fields are bullets (`- Field: value`), so they never collide here.
fn entry_field(lines: &[&str], field: &str) -> Option<String> {
    lines
        .iter()
        .map(|line| line.trim())
        .take_while(|line| !line.starts_with("### Proposal "))
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            let value = value.trim();
            (name.eq_ignore_ascii_case(field) && !value.is_empty()).then(|| value.to_string())
        })
}

pub(crate) fn discussion_entry_heading_indices(lines: &[&str]) -> Vec<usize> {
    lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| {
            let trimmed = line.trim_start();
            (trimmed.starts_with("## ")
                && !trimmed.starts_with("### ")
                && heading_has_status_field(lines, index))
            .then_some(index)
        })
        .collect()
}

fn heading_has_status_field(lines: &[&str], start: usize) -> bool {
    for line in lines.iter().skip(start + 1) {
        let trimmed = line.trim();
        if trimmed.starts_with("### Proposal ") {
            return false;
        }
        if trimmed.starts_with("## ") && !trimmed.starts_with("### ") {
            return false;
        }
        if let Some((field, _)) = trimmed.split_once(':') {
            if field.eq_ignore_ascii_case("Status") {
                return true;
            }
        }
    }
    false
}

fn entry_is_active(lines: &[&str]) -> bool {
    lines.iter().any(|line| {
        let trimmed = line.trim();
        let Some((field, value)) = trimmed.split_once(':') else {
            return false;
        };
        field.eq_ignore_ascii_case("Status") && value.trim().eq_ignore_ascii_case("active")
    })
}

fn parse_status(status: &str) -> ProposalStatus {
    match status {
        "active" => ProposalStatus::Active,
        "parked" => ProposalStatus::Parked,
        "rejected" => ProposalStatus::Rejected,
        "chosen" => ProposalStatus::Chosen,
        _ => ProposalStatus::Unknown,
    }
}

fn parse_field_value(line: &str, field: &str) -> Option<Option<String>> {
    let prefix = format!("- {field}:");
    let remainder = line.strip_prefix(&prefix)?;
    let value = remainder.trim();
    if value.is_empty() {
        Some(None)
    } else {
        Some(Some(value.to_string()))
    }
}

fn parse_any_field_value(line: &str) -> Option<(String, Option<String>)> {
    let remainder = line.strip_prefix("- ")?;
    let (field, value) = remainder.split_once(':')?;
    let field = field.trim();
    if field.is_empty() {
        return None;
    }
    let value = value.trim();
    Some((
        field.to_string(),
        if value.is_empty() {
            None
        } else {
            Some(value.to_string())
        },
    ))
}

#[cfg(test)]
pub fn proposal_evidence_blocker_by_label(
    worktree: &Path,
    label: &str,
) -> io::Result<Option<String>> {
    for document in read_discussion_documents(worktree, None)? {
        let proposals = parse_document_proposals(&document, None);
        if let Some(blocker) = proposals
            .iter()
            .find(|p| p.status == ProposalStatus::Active && p.label.eq_ignore_ascii_case(label))
            .and_then(evidence_gate_blocker)
        {
            return Ok(Some(blocker));
        }
    }
    Ok(None)
}

/// Stop-gate view of the discussion log.
///
/// Issue #3465: the canonical discussion log is machine-local **project**
/// scoped, so every session of the repository reads the same active
/// proposals. Blocking Stop on a proposal another session owns leaves the
/// unrelated session with no non-destructive exit (`discuss.park` /
/// `resolve` / `reject` all rewrite the owner's state). `started` therefore
/// scopes the gate: it gets the `Origin Session` and `Origin Conversation` an
/// entry records and says whether the caller opened it. An entry that records
/// neither belongs to nobody and holds nobody (hook-registration-ownership
/// FR-052, hooks-redesign-gate-triage AC-058).
pub fn discussion_stop_blocker(
    worktree: &Path,
    started: impl Fn(Option<&str>, Option<&str>) -> bool,
) -> io::Result<Option<PendingDiscussionResume>> {
    for document in read_discussion_documents(worktree, None)? {
        let mut proposals = parse_document_proposals(&document, None);
        proposals.retain(|proposal| {
            let field =
                |name| proposal_entry_field(&document.content, proposal.header_line_index, name);
            started(
                field(ORIGIN_SESSION_FIELD).as_deref(),
                field(ORIGIN_CONVERSATION_FIELD).as_deref(),
            )
        });
        if let Some(blocker) = select_pending_discussion_blocker(&proposals) {
            return Ok(Some(blocker));
        }
    }
    Ok(None)
}

/// The Goal Start this session has to settle before it changes anything.
///
/// The discussion log is shared by every session of the project, so the caller
/// is scoped by `Origin Session`: a goal another session
/// is about to start is that session's, and must not stop this one. The session
/// that carries that one's conversation on is not another one.
pub fn load_pending_goal(
    worktree: &Path,
    current_session_id: Option<&str>,
) -> io::Result<Option<PendingDiscussionGoal>> {
    for document in read_discussion_documents(worktree, current_session_id)? {
        let proposals = parse_document_proposals(&document, current_session_id);
        if let Some(goal) = select_pending_goal(&proposals) {
            return Ok(Some(goal));
        }
    }
    Ok(None)
}

/// [`load_pending_goal`] without spawning a process.
pub fn load_pending_goal_from_worktree_files(
    worktree: &Path,
    current_session_id: Option<&str>,
) -> io::Result<Option<PendingDiscussionGoal>> {
    PendingGoalReader {
        session_id: current_session_id.map(str::to_string),
        ..Default::default()
    }
    .load(worktree)
}

#[cfg(test)]
thread_local! {
    /// Issue #5379: canonical discussion documents read from disk on this
    /// thread. The Work projection must not pay this once per Work row.
    static CANONICAL_DISCUSSION_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub fn canonical_discussion_reads() -> usize {
    CANONICAL_DISCUSSION_READS.with(|count| count.get())
}

/// Pending-goal reads for one Work projection.
///
/// Issue #5379: every Work row of a repository resolves to the same
/// machine-local discussions file, and the projection asked for it once per
/// row (hundreds of reads and parses of the same file per refresh). The
/// canonical document is read once per reader; only the worktree-local legacy
/// fallback is still consulted per worktree.
#[derive(Debug, Default, Clone)]
pub struct PendingGoalReader {
    canonical: std::cell::RefCell<
        std::collections::HashMap<PathBuf, std::sync::Arc<CanonicalPendingGoal>>,
    >,
    /// The session asking. `None` reads the goals of every session.
    session_id: Option<String>,
}

#[derive(Debug)]
struct CanonicalPendingGoal {
    goal: Option<PendingDiscussionGoal>,
    allows_legacy: bool,
}

impl PendingGoalReader {
    pub fn load(&self, worktree: &Path) -> io::Result<Option<PendingDiscussionGoal>> {
        // SPEC-3214 (FR-007): prefer the machine-local home work-notes file.
        // Unlike `canonical_discussions_path` this stays subprocess-free (the
        // repo hash comes from config-file reads), which is why this worktree
        // variant exists for the hook health snapshot.
        let home_path = gwt_core::paths::gwt_work_notes_discussions_path(worktree);
        let canonical_path = if home_path.exists() {
            home_path
        } else {
            worktree.join(CANONICAL_DISCUSSIONS_DISPLAY_PATH)
        };
        let cached = self.canonical.borrow().get(&canonical_path).cloned();
        let canonical = match cached {
            Some(canonical) => canonical,
            None => {
                let canonical = std::sync::Arc::new(read_canonical_pending_goal(
                    &canonical_path,
                    self.session_id.as_deref(),
                )?);
                self.canonical
                    .borrow_mut()
                    .insert(canonical_path, std::sync::Arc::clone(&canonical));
                canonical
            }
        };
        if canonical.goal.is_some() {
            return Ok(canonical.goal.clone());
        }
        let legacy_path = worktree.join(DISCUSSION_RELATIVE_PATH);
        if !canonical.allows_legacy || !legacy_path.exists() {
            return Ok(None);
        }
        let document = DiscussionDocument {
            content: std::fs::read_to_string(&legacy_path)?,
            path: legacy_path,
            source: DiscussionSource::Legacy,
        };
        Ok(select_pending_goal(&parse_document_proposals(
            &document, None,
        )))
    }
}

fn read_canonical_pending_goal(
    canonical_path: &Path,
    current_session_id: Option<&str>,
) -> io::Result<CanonicalPendingGoal> {
    if !canonical_path.exists() {
        return Ok(CanonicalPendingGoal {
            goal: None,
            allows_legacy: true,
        });
    }
    #[cfg(test)]
    CANONICAL_DISCUSSION_READS.with(|count| count.set(count.get() + 1));
    let document = DiscussionDocument {
        content: std::fs::read_to_string(canonical_path)?,
        path: canonical_path.to_path_buf(),
        source: DiscussionSource::Canonical,
    };
    let goal = select_pending_goal(&parse_document_proposals(&document, current_session_id));
    // The legacy fallback only matters when the canonical log yields nothing.
    let allows_legacy =
        goal.is_none() && canonical_allows_legacy_fallback(&document.content, current_session_id);
    Ok(CanonicalPendingGoal {
        goal,
        allows_legacy,
    })
}

pub fn set_proposal_goal_pending_by_label(
    worktree: &Path,
    label: &str,
    condition: &str,
    current_session: Option<&str>,
) -> io::Result<bool> {
    let condition = normalize_goal_condition(condition);
    if condition.is_empty() {
        return Ok(false);
    }
    upsert_proposal_fields_by_label(
        worktree,
        label,
        current_session,
        &[
            ("Goal Condition", condition.as_str()),
            ("Goal State", "pending"),
        ],
        |_| false,
    )
}

pub fn set_proposal_goal_state_by_label(
    worktree: &Path,
    label: &str,
    state: &str,
    current_session: Option<&str>,
) -> io::Result<bool> {
    upsert_proposal_fields_by_label(
        worktree,
        label,
        current_session,
        &[("Goal State", normalize_goal_condition(state).as_str())],
        |proposal| select_pending_goal(std::slice::from_ref(proposal)).is_some(),
    )
}

fn select_pending_resume(proposals: &[ParsedProposal]) -> Option<PendingDiscussionResume> {
    proposals
        .iter()
        .find(|proposal| {
            proposal.status == ProposalStatus::Active && proposal.next_question.is_some()
        })
        .or_else(|| {
            proposals
                .iter()
                .find(|proposal| proposal.status == ProposalStatus::Active)
        })
        .map(|proposal| PendingDiscussionResume {
            proposal_label: proposal.label.clone(),
            proposal_title: proposal.title.clone(),
            next_question: proposal.next_question.clone(),
        })
}

fn select_pending_discussion_blocker(
    proposals: &[ParsedProposal],
) -> Option<PendingDiscussionResume> {
    proposals
        .iter()
        .find(|proposal| {
            proposal.status == ProposalStatus::Active && proposal.next_question.is_some()
        })
        .map(|proposal| PendingDiscussionResume {
            proposal_label: proposal.label.clone(),
            proposal_title: proposal.title.clone(),
            next_question: proposal.next_question.clone(),
        })
        .or_else(|| {
            proposals
                .iter()
                .filter(|proposal| proposal.status == ProposalStatus::Active)
                .find_map(|proposal| {
                    evidence_gate_blocker(proposal).map(|reason| PendingDiscussionResume {
                        proposal_label: proposal.label.clone(),
                        proposal_title: proposal.title.clone(),
                        next_question: Some(reason),
                    })
                })
        })
}

fn select_pending_goal(proposals: &[ParsedProposal]) -> Option<PendingDiscussionGoal> {
    proposals
        .iter()
        .filter(|proposal| {
            !matches!(
                proposal.status,
                ProposalStatus::Parked | ProposalStatus::Rejected
            )
        })
        .find_map(|proposal| {
            let state = field_value(proposal, "Goal State")?;
            if !state.eq_ignore_ascii_case("pending") {
                return None;
            }
            let condition = field_value(proposal, "Goal Condition")?;
            let condition = condition.trim();
            if condition.is_empty() {
                return None;
            }
            Some(PendingDiscussionGoal {
                proposal_label: proposal.label.clone(),
                proposal_title: proposal.title.clone(),
                condition: condition.to_string(),
            })
        })
}

/// Write all `fields` of one proposal in a single locked rewrite.
fn upsert_proposal_fields_by_label(
    worktree: &Path,
    label: &str,
    current_session: Option<&str>,
    fields: &[(&str, &str)],
    waiting: impl Fn(&ParsedProposal) -> bool,
) -> io::Result<bool> {
    crate::work_notes::with_work_notes_lock(worktree, || {
        let Some(document) = read_mutable_discussion_document(worktree)? else {
            return Ok(false);
        };
        let Some(target) = writable_proposal(
            &document,
            label,
            current_session,
            |proposal| {
                !matches!(
                    proposal.status,
                    ProposalStatus::Parked | ProposalStatus::Rejected
                )
            },
            waiting,
        )?
        else {
            return Ok(false);
        };

        let mut lines: Vec<String> = document.content.lines().map(str::to_string).collect();
        let start = target.header_line_index + 1;
        for (field, value) in fields {
            let prefix = format!("- {field}:");
            let existing = lines
                .iter()
                .enumerate()
                .skip(start)
                .take_while(|(_, line)| !line.trim_start().starts_with("### Proposal "))
                .find_map(|(index, line)| line.trim_start().starts_with(&prefix).then_some(index));
            match existing {
                Some(index) => {
                    let indent_len = lines[index].len() - lines[index].trim_start().len();
                    let indent: String = lines[index].chars().take(indent_len).collect();
                    lines[index] = format!("{indent}- {field}: {value}");
                }
                None => lines.insert(start, format!("- {field}: {value}")),
            }
        }
        write_discussion_content(&document.path, lines, document.content.ends_with('\n'))?;
        Ok(true)
    })
}

fn write_discussion_content(
    discussion_path: &Path,
    lines: Vec<String>,
    had_trailing_newline: bool,
) -> io::Result<()> {
    let rewritten = lines.join("\n");
    let final_content = if had_trailing_newline {
        format!("{rewritten}\n")
    } else {
        rewritten
    };
    write_discussions(discussion_path, &final_content)
}

fn normalize_goal_condition(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn evidence_gate_blocker(proposal: &ParsedProposal) -> Option<String> {
    let exit_blockers = field_value(proposal, "Exit Blockers");
    if is_blocking_value(exit_blockers.as_deref()) {
        return Some(format!(
            "Exit Blockers remain unresolved: {}",
            exit_blockers.unwrap_or_default()
        ));
    }

    let required_fields = [
        "Implementation Proof",
        "SPEC/Issue Proof",
        "Gap Check Proof",
        "Official Docs Proof",
        "External Research Proof",
    ];
    for field in required_fields {
        let value = field_value(proposal, field);
        if !is_acceptable_proof(value.as_deref()) {
            return Some(format!("{field} is missing or incomplete"));
        }
    }

    let evidence_blocker = match field_value(proposal, "Evidence Gate") {
        Some(value) if value.eq_ignore_ascii_case("complete") => None,
        Some(value) => Some(format!("Evidence Gate is not complete: {value}")),
        None => Some("Evidence Gate is missing".to_string()),
    };
    if evidence_blocker.is_some() {
        return evidence_blocker;
    }

    depth_gate_blocker(proposal)
}

fn depth_gate_blocker(proposal: &ParsedProposal) -> Option<String> {
    let question_ledger = field_value(proposal, "Question Ledger");
    if !is_acceptable_depth_ledger(question_ledger.as_deref()) {
        return Some("Question Ledger is missing or incomplete".to_string());
    }

    match field_value(proposal, "Depth Gate") {
        Some(value) if value.eq_ignore_ascii_case("complete") => None,
        Some(value) if is_deferred_depth_gate(&value) => None,
        Some(value) => Some(format!("Depth Gate is not complete: {value}")),
        None => Some("Depth Gate is missing".to_string()),
    }
}

fn field_value(proposal: &ParsedProposal, field: &str) -> Option<String> {
    proposal
        .fields
        .iter()
        .rev()
        .find(|(candidate, _)| candidate.eq_ignore_ascii_case(field))
        .and_then(|(_, value)| value.clone())
}

fn is_acceptable_proof(value: Option<&str>) -> bool {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return false;
    };
    let lower = value.to_ascii_lowercase();
    if let Some(reason) = lower.strip_prefix("not-applicable:") {
        return !reason.trim().is_empty();
    }
    !is_placeholder_value(value)
}

fn is_blocking_value(value: Option<&str>) -> bool {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return false;
    };
    !matches!(
        value.to_ascii_lowercase().as_str(),
        "none" | "resolved" | "complete" | "closed" | "n/a" | "not-applicable"
    )
}

fn is_placeholder_value(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "tbd" | "todo" | "unknown" | "unverified" | "none" | "n/a" | "not-applicable"
    )
}

fn is_acceptable_depth_ledger(value: Option<&str>) -> bool {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return false;
    };
    !is_placeholder_value(value)
}

fn is_deferred_depth_gate(value: &str) -> bool {
    let value = value.trim();
    let lower = value.to_ascii_lowercase();
    let Some(reason) = lower
        .strip_prefix("deferred(")
        .and_then(|rest| rest.strip_suffix(')'))
    else {
        return false;
    };
    !reason.trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened_by(id: &'static str) -> impl Fn(Option<&str>, Option<&str>) -> bool {
        move |session, _| session == Some(id)
    }
    use gwt_core::test_support::ScopedGwtHome;

    fn legacy_target(title: &str) -> ProposalTarget {
        ProposalTarget {
            title: title.into(),
            origin_session: None,
        }
    }

    fn sample_discussion() -> &'static str {
        r#"## Discussion TODO

### Proposal A - Hook-driven resume [active]
- Summary: Keep unfinished discussion state in the local artifact.
- Implementation Proof: discussion implementation inspected
- SPEC/Issue Proof: Issue 4956 checked
- Gap Check Proof: migration checked
- Official Docs Proof: not-applicable: local behavior
- External Research Proof: not-applicable: local behavior
- Exit Blockers: none
- Depth Mode: normal
- Question Ledger: scope and verification checked
- Depth Gate: complete
- Evidence Gate: complete
- Open Questions: Whether Stop should drive the resume path.
- Dependency Checks: Hook events already exist.
- Deferred Decisions: Exact prompt copy.
- Next Question: Should SessionStart or UserPromptSubmit surface the resume proposal?
- Promotable Changes: Add runtime-state handoff.

### Proposal B - Manual follow-up only [parked]
- Summary: Keep resume entirely manual.
- Open Questions:
- Dependency Checks:
- Deferred Decisions:
- Next Question:
- Promotable Changes:
"#
    }

    fn write_canonical_discussion(dir: &Path, body: &str) -> std::path::PathBuf {
        // SPEC-3214 (FR-007): the canonical discussion log is the
        // machine-local home work-notes file.
        let path = gwt_core::paths::gwt_work_notes_discussions_path(dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, body).unwrap();
        path
    }

    fn read_canonical_discussion(dir: &Path) -> String {
        std::fs::read_to_string(gwt_core::paths::gwt_work_notes_discussions_path(dir)).unwrap()
    }

    fn active_canonical_discussion() -> &'static str {
        r#"# Discussions

## 2026-06-17 — Managed Hooks UX

Status: active
Topics: managed-hooks
Related SPECs: #1935

Summary:
The discussion is still in progress.

### Proposal A - Canonical discussion state [active]
- Summary: Keep active discussion state in the canonical discussion log.
- Implementation Proof: crates/gwt/src/discussion_resume.rs inspected
- SPEC/Issue Proof: SPEC-1935 checked
- Gap Check Proof: scope/integration/failure/migration/verification checked
- Official Docs Proof: not-applicable: local-only behavior
- External Research Proof: not-applicable: local-only behavior
- Exit Blockers: none
- Depth Mode: normal
- Question Ledger: state file boundary and hook fallback covered
- Depth Gate: complete
- Next Question: Which hook should resume this discussion?
- Evidence Gate: complete
"#
    }

    #[test]
    fn load_pending_resume_reads_active_canonical_discussions_md() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        write_canonical_discussion(dir.path(), active_canonical_discussion());

        let pending = load_pending_resume(dir.path()).unwrap();

        assert_eq!(
            pending,
            Some(PendingDiscussionResume {
                proposal_label: "Proposal A".to_string(),
                proposal_title: "Canonical discussion state".to_string(),
                next_question: Some("Which hook should resume this discussion?".to_string()),
            })
        );
        let blocker = discussion_stop_blocker(dir.path(), |_, _| true)
            .unwrap()
            .expect("canonical active proposal should block Stop");
        assert_eq!(blocker.proposal_label, "Proposal A");
    }

    #[test]
    fn canonical_completed_entries_do_not_block_even_with_active_looking_proposals() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        write_canonical_discussion(
            dir.path(),
            r#"# Discussions

## 2026-06-16 — Old decision

Status: completed

### Proposal A - Historical proposal [active]
- Next Question: This old question should not resume.

## 2026-06-17 — New decision

Status: active

### Proposal B - Already chosen [chosen]
- Goal State: started
- Next Question: Chosen proposal should not block.
"#,
        );

        assert_eq!(load_pending_resume(dir.path()).unwrap(), None);
        assert_eq!(
            discussion_stop_blocker(dir.path(), |_, _| true).unwrap(),
            None
        );
    }

    #[test]
    fn canonical_completed_entries_without_active_entry_do_not_block() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        write_canonical_discussion(
            dir.path(),
            r#"# Discussions

## 2026-06-16 — Old decision

Status: completed

### Proposal A - Historical proposal [active]
- Next Question: This old question should not resume.
"#,
        );

        assert_eq!(load_pending_resume(dir.path()).unwrap(), None);
        assert_eq!(
            discussion_stop_blocker(dir.path(), |_, _| true).unwrap(),
            None
        );
    }

    #[test]
    fn canonical_without_pending_discussion_state_falls_back_to_legacy() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        write_canonical_discussion(
            dir.path(),
            r#"# Discussions

## 2026-06-16 — Old decision

Status: completed

### Proposal A - Historical proposal [chosen]
- Goal State: started
"#,
        );
        let legacy_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
        std::fs::write(&legacy_path, sample_discussion()).unwrap();

        let pending = load_pending_resume(dir.path()).unwrap();

        assert_eq!(
            pending,
            Some(PendingDiscussionResume {
                proposal_label: "Proposal A".to_string(),
                proposal_title: "Hook-driven resume".to_string(),
                next_question: Some(
                    "Should SessionStart or UserPromptSubmit surface the resume proposal?"
                        .to_string()
                ),
            })
        );
    }

    #[test]
    fn canonical_completed_state_canonicalizes_legacy_fallback_for_status_mutation() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        write_canonical_discussion(
            dir.path(),
            r#"# Discussions

## 2026-06-16 — Old decision

Status: completed

### Proposal A - Historical proposal [chosen]
- Goal State: started
"#,
        );
        let legacy_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
        std::fs::write(&legacy_path, sample_discussion()).unwrap();

        let changed = set_proposal_status_by_label(
            dir.path(),
            "Proposal A",
            "chosen",
            None,
            Some(&legacy_target("Hook-driven resume")),
        )
        .unwrap()
        .is_some();

        assert!(changed);
        let canonical = read_canonical_discussion(dir.path());
        assert!(canonical.contains("## Legacy gwt-discussion state"));
        assert!(canonical.contains("### Proposal A - Hook-driven resume [chosen]"));
        assert_eq!(load_pending_resume(dir.path()).unwrap(), None);
        assert_eq!(
            discussion_stop_blocker(dir.path(), |_, _| true).unwrap(),
            None
        );
    }

    #[test]
    fn canonical_completed_state_canonicalizes_legacy_fallback_for_goal_mutation() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        write_canonical_discussion(
            dir.path(),
            r#"# Discussions

## 2026-06-16 — Old decision

Status: completed

### Proposal A - Historical proposal [chosen]
- Goal State: started
"#,
        );
        let legacy_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
        std::fs::write(
            &legacy_path,
            r#"## Discussion TODO

### Proposal A - Hook-driven resume [chosen]
- Summary: Keep unfinished discussion state in the local artifact.
- Promotable Changes: Add runtime-state handoff.
"#,
        )
        .unwrap();

        let changed = set_proposal_goal_pending_by_label(
            dir.path(),
            "Proposal A",
            "complete the managed hook discussion handoff",
            None,
        )
        .unwrap();

        assert!(changed);
        let canonical = read_canonical_discussion(dir.path());
        assert!(canonical.contains("## Legacy gwt-discussion state"));
        assert!(canonical.contains("- Goal State: pending"));
        assert_eq!(
            load_pending_goal(dir.path(), None)
                .unwrap()
                .map(|goal| goal.condition),
            Some("complete the managed hook discussion handoff".to_string())
        );
    }

    #[test]
    fn canonical_active_entry_without_pending_resume_does_not_fallback_to_legacy() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        write_canonical_discussion(
            dir.path(),
            r#"# Discussions

## 2026-06-17 — Current discussion

Status: active

### Proposal A - Already chosen [chosen]
- Goal State: started
- Next Question: Legacy should not win.
"#,
        );
        let legacy_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
        std::fs::write(&legacy_path, sample_discussion()).unwrap();

        assert_eq!(load_pending_resume(dir.path()).unwrap(), None);
        assert_eq!(
            discussion_stop_blocker(dir.path(), |_, _| true).unwrap(),
            None
        );
    }

    #[test]
    fn legacy_discussion_mutation_canonicalizes_to_home_work_notes() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let legacy_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
        std::fs::write(&legacy_path, sample_discussion()).unwrap();

        let changed = set_proposal_status_by_label(
            dir.path(),
            "Proposal A",
            "chosen",
            None,
            Some(&legacy_target("Hook-driven resume")),
        )
        .unwrap()
        .is_some();

        assert!(changed);
        let legacy = std::fs::read_to_string(&legacy_path).unwrap();
        assert!(
            legacy.contains("### Proposal A - Hook-driven resume [active]"),
            "legacy fallback should not receive new writes: {legacy}"
        );
        // SPEC-3214 (FR-007): canonicalization targets the machine-local home
        // work-notes file, never the git-tracked repo-local one.
        let canonical = read_canonical_discussion(dir.path());
        assert!(
            canonical.contains("### Proposal A - Hook-driven resume [chosen]"),
            "mutation should be written to the home discussions.md: {canonical}"
        );
        assert!(
            !gwt_core::paths::gwt_repo_local_discussions_path(dir.path()).exists(),
            "mutation must not create the repo-local discussions.md"
        );
    }

    /// SPEC-3214 (FR-007): a pre-migration repo-local discussion log is
    /// imported into the home work-notes file on the first mutation. The
    /// repo-local source stays intact (it is git-tracked) and stops
    /// receiving writes.
    #[test]
    fn repo_local_discussion_mutation_migrates_into_home_work_notes() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let repo_local = gwt_core::paths::gwt_repo_local_discussions_path(dir.path());
        std::fs::create_dir_all(repo_local.parent().unwrap()).unwrap();
        std::fs::write(&repo_local, active_canonical_discussion()).unwrap();

        let changed = set_proposal_status_by_label(
            dir.path(),
            "Proposal A",
            "chosen",
            None,
            Some(&legacy_target("Canonical discussion state")),
        )
        .unwrap()
        .is_some();

        assert!(changed);
        assert_eq!(
            std::fs::read_to_string(&repo_local).unwrap(),
            active_canonical_discussion(),
            "the git-tracked repo-local log must be left untouched"
        );
        let canonical = read_canonical_discussion(dir.path());
        assert!(
            canonical.contains("### Proposal A - Canonical discussion state [chosen]"),
            "mutation should land in the imported home file: {canonical}"
        );
    }

    #[test]
    fn load_pending_resume_prefers_active_proposal_with_next_question() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let discussion_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(discussion_path.parent().unwrap()).unwrap();
        std::fs::write(&discussion_path, sample_discussion()).unwrap();

        let pending = load_pending_resume(dir.path()).unwrap();

        assert_eq!(
            pending,
            Some(PendingDiscussionResume {
                proposal_label: "Proposal A".to_string(),
                proposal_title: "Hook-driven resume".to_string(),
                next_question: Some(
                    "Should SessionStart or UserPromptSubmit surface the resume proposal?"
                        .to_string()
                ),
            })
        );
    }

    #[test]
    fn load_pending_resume_ignores_parked_proposals() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let discussion_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(discussion_path.parent().unwrap()).unwrap();
        std::fs::write(
            &discussion_path,
            r#"## Discussion TODO

### Proposal A - Hook-driven resume [parked]
- Summary: Keep unfinished discussion state in the local artifact.
- Open Questions:
- Dependency Checks:
- Deferred Decisions:
- Next Question: Should SessionStart surface a proposal?
- Promotable Changes:
"#,
        )
        .unwrap();

        let pending = load_pending_resume(dir.path()).unwrap();

        assert_eq!(pending, None);
    }

    #[test]
    fn park_pending_resume_updates_matching_active_proposal() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let discussion_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(discussion_path.parent().unwrap()).unwrap();
        std::fs::write(&discussion_path, sample_discussion()).unwrap();

        let changed = park_pending_resume(
            dir.path(),
            &PendingDiscussionResume {
                proposal_label: "Proposal A".to_string(),
                proposal_title: "Hook-driven resume".to_string(),
                next_question: None,
            },
        )
        .unwrap();

        assert!(changed);
        let updated = read_canonical_discussion(dir.path());
        assert!(updated.contains("### Proposal A - Hook-driven resume [parked]"));
        assert!(!updated.contains("### Proposal A - Hook-driven resume [active]"));
    }

    #[test]
    fn build_resume_prompt_includes_focus_and_optional_question() {
        let prompt = build_resume_prompt(&PendingDiscussionResume {
            proposal_label: "Proposal A".to_string(),
            proposal_title: "Hook-driven resume".to_string(),
            next_question: Some("Which hook should surface the proposal?".to_string()),
        });
        assert!(prompt.contains("Use gwt-discussion"));
        assert!(prompt.contains("Proposal A - Hook-driven resume"));
        assert!(prompt.contains("Next question: Which hook should surface the proposal?"));

        let prompt_without_question = build_resume_prompt(&PendingDiscussionResume {
            proposal_label: "Proposal B".to_string(),
            proposal_title: "Manual follow-up only".to_string(),
            next_question: None,
        });
        assert!(!prompt_without_question.contains("Next question:"));
    }

    #[test]
    fn set_proposal_status_updates_active_to_chosen() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let discussion_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(discussion_path.parent().unwrap()).unwrap();
        std::fs::write(&discussion_path, sample_discussion()).unwrap();

        let changed = set_proposal_status_by_label(
            dir.path(),
            "Proposal A",
            "chosen",
            None,
            Some(&legacy_target("Hook-driven resume")),
        )
        .unwrap()
        .is_some();
        assert!(changed);
        let updated = read_canonical_discussion(dir.path());
        assert!(updated.contains("### Proposal A - Hook-driven resume [chosen]"));
        assert!(!updated.contains("### Proposal A - Hook-driven resume [active]"));
        // Other proposals remain untouched
        assert!(updated.contains("### Proposal B - Manual follow-up only [parked]"));
    }

    /// Issue #5075 (AC-2): copies of one proposal left behind by older
    /// updates share title and origin, so an explicit target resolves them
    /// as one proposal instead of refusing as ambiguous.
    #[test]
    fn set_proposal_status_resolves_duplicate_copies_of_one_target() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let block = "
### Proposal A - Same title [active]
- Implementation Proof: a.rs:1
";
        let body = format!(
            "## 2026-10-06 — Entry

Status: active
Origin Session: s1
{block}{block}{block}"
        );
        write_canonical_discussion(dir.path(), &body);

        let target = ProposalTarget {
            title: "Same title".to_string(),
            origin_session: Some("s1".to_string()),
        };
        let updated =
            set_proposal_status_by_label(dir.path(), "Proposal A", "parked", None, Some(&target))
                .unwrap()
                .expect("duplicate copies resolve as one target");
        assert_eq!(updated.title, "Same title");
        let content = read_canonical_discussion(dir.path());
        assert!(!content.contains("[active]"), "{content}");
        assert_eq!(
            content
                .matches("### Proposal A - Same title [parked]")
                .count(),
            3
        );
    }

    #[test]
    fn set_proposal_status_rewrites_only_trailing_status_tag_even_with_active_in_title() {
        // Regression: a proposal title that literally contains "[active]"
        // must NOT trick the setter into replacing the substring inside
        // the title. Only the terminal `[status]` tag should change.
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let discussion_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(discussion_path.parent().unwrap()).unwrap();
        std::fs::write(
            &discussion_path,
            concat!("### Proposal A - Toggle [active] state review [active]\n- Next Question: is this safe?\n", "- Implementation Proof: discussion implementation inspected\n- SPEC/Issue Proof: Issue 4956 checked\n- Gap Check Proof: migration checked\n- Official Docs Proof: not-applicable: local behavior\n- External Research Proof: not-applicable: local behavior\n- Exit Blockers: none\n- Depth Mode: normal\n- Question Ledger: scope and verification checked\n- Depth Gate: complete\n- Evidence Gate: complete\n"),
        )
        .unwrap();

        let changed = set_proposal_status_by_label(
            dir.path(),
            "Proposal A",
            "chosen",
            None,
            Some(&legacy_target("Toggle [active] state review")),
        )
        .unwrap()
        .is_some();
        assert!(changed);
        let updated = read_canonical_discussion(dir.path());
        // Trailing tag flipped to [chosen]; the title substring untouched.
        assert!(
            updated.contains("### Proposal A - Toggle [active] state review [chosen]"),
            "trailing tag must be rewritten, title substring preserved; got: {updated}"
        );
        // And no stray "[active] state review [active]" remains.
        assert!(
            !updated.contains("[active] state review [active]"),
            "trailing [active] must be replaced: {updated}"
        );
    }

    #[test]
    fn set_proposal_status_returns_false_for_non_active_or_missing_label() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let discussion_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(discussion_path.parent().unwrap()).unwrap();
        std::fs::write(&discussion_path, sample_discussion()).unwrap();

        // Already parked
        assert!(set_proposal_status_by_label(
            dir.path(),
            "Proposal B",
            "chosen",
            None,
            Some(&legacy_target("Manual follow-up only"))
        )
        .unwrap()
        .is_none());
        // Unknown label
        assert!(set_proposal_status_by_label(
            dir.path(),
            "Proposal Z",
            "chosen",
            None,
            Some(&legacy_target("Missing"))
        )
        .unwrap()
        .is_none());
    }

    #[test]
    fn set_proposal_status_returns_false_when_discussion_md_absent() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        assert!(set_proposal_status_by_label(
            dir.path(),
            "Proposal A",
            "chosen",
            None,
            Some(&legacy_target("Missing"))
        )
        .unwrap()
        .is_none());
    }

    #[test]
    fn clear_proposal_next_question_blanks_line_for_active_proposal() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let discussion_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(discussion_path.parent().unwrap()).unwrap();
        std::fs::write(&discussion_path, sample_discussion()).unwrap();

        let changed = clear_proposal_next_question(dir.path(), "Proposal A", None).unwrap();
        assert!(changed);
        let updated = read_canonical_discussion(dir.path());
        assert!(updated.contains("- Next Question:\n"));
        assert!(!updated.contains(
            "- Next Question: Should SessionStart or UserPromptSubmit surface the resume proposal?"
        ));
    }

    #[test]
    fn parse_helpers_fall_back_to_active_without_question() {
        let proposals = parse_proposals(
            r#"## Discussion TODO

### Proposal C - Resume fallback [active]
- Summary: Keep the proposal active.
- Next Question:

### Proposal D - Already chosen [chosen]
- Summary: Done.
"#,
        );

        assert_eq!(parse_status("active"), ProposalStatus::Active);
        assert_eq!(parse_status("unexpected"), ProposalStatus::Unknown);
        assert_eq!(
            parse_field_value("- Next Question: clarify resume state", "Next Question"),
            Some(Some("clarify resume state".to_string()))
        );
        assert_eq!(
            parse_field_value("- Next Question:", "Next Question"),
            Some(None)
        );
        assert_eq!(
            parse_any_field_value("- Evidence Gate: complete"),
            Some(("Evidence Gate".to_string(), Some("complete".to_string())))
        );

        let pending = select_pending_resume(&proposals).expect("pending proposal");
        assert_eq!(pending.proposal_label, "Proposal C");
        assert_eq!(pending.next_question, None);

        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        assert_eq!(load_pending_resume(dir.path()).unwrap(), None);
    }

    #[test]
    fn discussion_stop_blocker_reports_exit_blockers_without_next_question() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let discussion_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(discussion_path.parent().unwrap()).unwrap();
        std::fs::write(
            &discussion_path,
            "## Discussion TODO\n\n\
             ### Proposal A - Evidence gap [active]\n\
             - Summary: Root cause is still hypothetical.\n\
             - Implementation Proof: crates/gwt/src/foo.rs inspected\n\
             - SPEC/Issue Proof: SPEC-1935 checked\n\
             - Gap Check Proof: scope/integration/failure/migration/verification checked\n\
             - Official Docs Proof: not-applicable: local-only behavior\n\
             - External Research Proof: not-applicable: local-only behavior\n\
             - Exit Blockers: root cause has no reproducer yet\n\
             - Next Question:\n\
             - Evidence Gate: open\n",
        )
        .unwrap();

        let pending = discussion_stop_blocker(dir.path(), |_, _| true)
            .unwrap()
            .expect("exit blocker should keep discussion active");
        assert_eq!(pending.proposal_label, "Proposal A");
        assert!(pending
            .next_question
            .as_deref()
            .unwrap_or("")
            .contains("Exit Blockers remain unresolved"));
    }

    #[test]
    fn discussion_stop_blocker_is_silent_when_evidence_gate_is_complete() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let discussion_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(discussion_path.parent().unwrap()).unwrap();
        std::fs::write(
            &discussion_path,
            "## Discussion TODO\n\n\
             ### Proposal A - Evidence complete [active]\n\
             - Summary: Evidence is complete.\n\
             - Implementation Proof: crates/gwt/src/discussion_resume.rs inspected and focused tests run\n\
             - SPEC/Issue Proof: SPEC-1935 spec/plan/tasks checked\n\
             - Gap Check Proof: scope/integration/failure/migration/verification checked\n\
             - Official Docs Proof: Claude Code hooks docs checked\n\
             - External Research Proof: not-applicable: local-only behavior\n\
             - Exit Blockers: none\n\
             - Depth Mode: normal\n\
             - Question Ledger: scope boundary, integration, failure, migration, verification checked\n\
             - Depth Gate: complete\n\
             - Next Question:\n\
             - Evidence Gate: complete\n",
        )
        .unwrap();

        assert_eq!(
            discussion_stop_blocker(dir.path(), |_, _| true).unwrap(),
            None
        );
        assert_eq!(
            proposal_evidence_blocker_by_label(dir.path(), "Proposal A").unwrap(),
            None
        );
    }

    #[test]
    fn discussion_stop_blocker_reports_depth_gate_without_next_question() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let discussion_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(discussion_path.parent().unwrap()).unwrap();
        std::fs::write(
            &discussion_path,
            "## Discussion TODO\n\n\
             ### Proposal A - Depth gap [active]\n\
             - Summary: Evidence is complete but depth is not.\n\
             - Implementation Proof: crates/gwt/src/discussion_resume.rs inspected and focused tests run\n\
             - SPEC/Issue Proof: SPEC-1935 spec/plan/tasks checked\n\
             - Gap Check Proof: scope/integration/failure/migration/verification checked\n\
             - Official Docs Proof: not-applicable: local-only behavior\n\
             - External Research Proof: not-applicable: local-only behavior\n\
             - Exit Blockers: none\n\
             - Depth Mode: normal\n\
             - Question Ledger: scope boundary checked only\n\
             - Depth Gate: open\n\
             - Next Question:\n\
             - Evidence Gate: complete\n",
        )
        .unwrap();

        let pending = discussion_stop_blocker(dir.path(), |_, _| true)
            .unwrap()
            .expect("depth blocker should keep discussion active");
        assert_eq!(pending.proposal_label, "Proposal A");
        assert!(pending
            .next_question
            .as_deref()
            .unwrap_or("")
            .contains("Depth Gate is not complete"));
    }

    #[test]
    fn proposal_evidence_blocker_reports_missing_proofs() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let discussion_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(discussion_path.parent().unwrap()).unwrap();
        std::fs::write(
            &discussion_path,
            "## Discussion TODO\n\n\
             ### Proposal A - Missing proof [active]\n\
             - Summary: Missing proof.\n\
             - Exit Blockers: none\n\
             - Next Question:\n\
             - Evidence Gate: complete\n",
        )
        .unwrap();

        let blocker = proposal_evidence_blocker_by_label(dir.path(), "Proposal A")
            .unwrap()
            .expect("missing proof should block resolve");
        assert!(blocker.contains("Implementation Proof"));
    }

    #[test]
    fn proposal_evidence_blocker_accepts_deferred_depth_gate_with_reason() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let discussion_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(discussion_path.parent().unwrap()).unwrap();
        std::fs::write(
            &discussion_path,
            "## Discussion TODO\n\n\
             ### Proposal A - Deferred depth [active]\n\
             - Summary: Defers the remaining deepening work.\n\
             - Implementation Proof: crates/gwt/src/discussion_resume.rs inspected\n\
             - SPEC/Issue Proof: SPEC-1935 checked\n\
             - Gap Check Proof: scope/integration/failure/migration/verification checked\n\
             - Official Docs Proof: not-applicable: local-only behavior\n\
             - External Research Proof: not-applicable: local-only behavior\n\
             - Exit Blockers: none\n\
             - Depth Mode: normal\n\
             - Question Ledger: scope and integration covered; remaining alternatives deferred to next SPEC phase\n\
             - Depth Gate: deferred(remaining alternatives are out of scope for this Action Bundle)\n\
             - Next Question:\n\
             - Evidence Gate: complete\n",
        )
        .unwrap();

        assert_eq!(
            proposal_evidence_blocker_by_label(dir.path(), "Proposal A").unwrap(),
            None
        );
    }

    #[test]
    fn proposal_evidence_blocker_rejects_deferred_depth_gate_without_reason() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let discussion_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(discussion_path.parent().unwrap()).unwrap();
        std::fs::write(
            &discussion_path,
            "## Discussion TODO\n\n\
             ### Proposal A - Empty deferred depth [active]\n\
             - Summary: Defers without saying why.\n\
             - Implementation Proof: crates/gwt/src/discussion_resume.rs inspected\n\
             - SPEC/Issue Proof: SPEC-1935 checked\n\
             - Gap Check Proof: scope/integration/failure/migration/verification checked\n\
             - Official Docs Proof: not-applicable: local-only behavior\n\
             - External Research Proof: not-applicable: local-only behavior\n\
             - Exit Blockers: none\n\
             - Depth Mode: normal\n\
             - Question Ledger: scope checked\n\
             - Depth Gate: deferred()\n\
             - Next Question:\n\
             - Evidence Gate: complete\n",
        )
        .unwrap();

        let blocker = proposal_evidence_blocker_by_label(dir.path(), "Proposal A")
            .unwrap()
            .expect("empty deferred reason should block resolve");
        assert!(blocker.contains("Depth Gate"));
    }

    #[test]
    fn proposal_evidence_blocker_rejects_not_applicable_without_reason() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let discussion_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(discussion_path.parent().unwrap()).unwrap();
        std::fs::write(
            &discussion_path,
            "## Discussion TODO\n\n\
             ### Proposal A - Empty not applicable [active]\n\
             - Summary: Missing proof reason.\n\
             - Implementation Proof: crates/gwt/src/discussion_resume.rs inspected\n\
             - SPEC/Issue Proof: SPEC-1935 checked\n\
             - Gap Check Proof: scope/integration/failure/migration/verification checked\n\
             - Official Docs Proof: not-applicable:\n\
             - External Research Proof: not-applicable: local-only behavior\n\
             - Exit Blockers: none\n\
             - Next Question:\n\
             - Evidence Gate: complete\n",
        )
        .unwrap();

        let blocker = proposal_evidence_blocker_by_label(dir.path(), "Proposal A")
            .unwrap()
            .expect("empty not-applicable reason should block resolve");
        assert!(blocker.contains("Official Docs Proof"));
    }

    #[test]
    fn load_pending_goal_reads_chosen_proposal_with_pending_goal_state() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let discussion_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(discussion_path.parent().unwrap()).unwrap();
        std::fs::write(
            &discussion_path,
            "## Discussion TODO\n\n\
             ### Proposal A - Goal handoff [chosen]\n\
             - Summary: Action Bundle is approved.\n\
             - Goal Condition: finish SPEC-3050 verification handoff with tests green\n\
             - Goal State: pending\n",
        )
        .unwrap();

        let pending = load_pending_goal(dir.path(), None)
            .unwrap()
            .expect("pending goal");

        assert_eq!(
            pending,
            PendingDiscussionGoal {
                proposal_label: "Proposal A".to_string(),
                proposal_title: "Goal handoff".to_string(),
                condition: "finish SPEC-3050 verification handoff with tests green".to_string(),
            }
        );
    }

    #[test]
    fn goal_state_helpers_upsert_pending_and_started_state() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let discussion_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(discussion_path.parent().unwrap()).unwrap();
        std::fs::write(
            &discussion_path,
            "## Discussion TODO\n\n\
             ### Proposal A - Goal handoff [chosen]\n\
             - Summary: Action Bundle is approved.\n\
             - Promotable Changes: Resume Build\n",
        )
        .unwrap();

        assert!(set_proposal_goal_pending_by_label(
            dir.path(),
            "Proposal A",
            "tests green and verification handoff ready",
            None
        )
        .unwrap());
        assert_eq!(
            load_pending_goal(dir.path(), None)
                .unwrap()
                .map(|goal| goal.condition),
            Some("tests green and verification handoff ready".to_string())
        );

        assert!(
            set_proposal_goal_state_by_label(dir.path(), "Proposal A", "started", None).unwrap()
        );
        assert_eq!(load_pending_goal(dir.path(), None).unwrap(), None);
        let updated = read_canonical_discussion(dir.path());
        assert!(updated.contains("- Goal State: started"));
        assert!(updated.contains("- Goal Condition: tests green and verification handoff ready"));
    }

    /// Issue #3465: the canonical discussion log is shared by every session
    /// of the project, so an entry owned by another session must not block
    /// this session's Stop.
    #[test]
    fn stop_blocker_ignores_entries_owned_by_another_session() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        write_canonical_discussion(
            dir.path(),
            r#"# Discussions

## 2026-08-04 — canonical SPEC readiness

Status: active
Origin Session: sess-owner

Summary:
Owned by the work/issue-3460 session.

### Proposal 3460-A - Canonical SPEC readiness [active]
- Summary: Investigating readiness derivation.
- Next Question: Should the not-ready wording be unified?
"#,
        );

        assert_eq!(
            discussion_stop_blocker(dir.path(), opened_by("sess-unrelated")).unwrap(),
            None,
            "another session's proposal must not block this session's Stop"
        );
        let owner = discussion_stop_blocker(dir.path(), opened_by("sess-owner"))
            .unwrap()
            .expect("the owning session must still be blocked");
        assert_eq!(owner.proposal_label, "Proposal 3460-A");
    }

    /// One session waiting for its goal to start must not stop the others.
    #[test]
    fn a_pending_goal_belongs_to_the_session_that_recorded_it() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let entry = |origin: &str| {
            format!(
                "# Discussions\n\n## 2026-12-24 — goal handoff\n\nStatus: active\n{origin}\n\
                 ### Proposal A - Goal handoff [chosen]\n\
                 - Goal Condition: tests green\n\
                 - Goal State: pending\n"
            )
        };
        let seen_by = |session: Option<&str>| {
            let git = load_pending_goal(dir.path(), session).unwrap();
            let files = load_pending_goal_from_worktree_files(dir.path(), session).unwrap();
            assert_eq!(git, files);
            git.is_some()
        };

        write_canonical_discussion(dir.path(), &entry("Origin Session: sess-owner\n"));
        assert!(seen_by(Some("sess-owner")));
        assert!(!seen_by(Some("sess-unrelated")));
        assert!(seen_by(None), "an unknown caller stays fail-closed");

        write_canonical_discussion(dir.path(), &entry(""));
        assert!(
            seen_by(Some("sess-unrelated")),
            "an entry that names no session applies to everyone"
        );
    }

    /// A restart gives the conversation another session. The goal it agreed on
    /// is still its own to start.
    #[test]
    fn a_pending_goal_stays_with_the_conversation_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let session = |conversation: &str, restored_from: Option<&str>| {
            let mut session =
                gwt_agent::Session::new(dir.path(), "work/goal", gwt_agent::AgentId::ClaudeCode);
            session.agent_session_id = Some(conversation.into());
            session.restore_source_session_id = restored_from.map(str::to_string);
            session.save(&sessions).unwrap();
            session.id
        };
        let owner = session("conversation-1", None);
        let resumed = session("conversation-1", None);
        let moved = session("conversation-2", Some(&resumed));
        let moved_again = session("conversation-3", Some(&moved));
        let unrelated = session("conversation-4", None);
        write_canonical_discussion(
            dir.path(),
            &format!(
                "# Discussions\n\n## 2026-12-24 — goal handoff\n\nStatus: active\n\
                 Origin Session: {resumed}\n\n\
                 ### Proposal A - Goal handoff [chosen]\n\
                 - Goal Condition: tests green\n\
                 - Goal State: pending\n"
            ),
        );
        let seen_by = |id: &str| load_pending_goal(dir.path(), Some(id)).unwrap().is_some();
        assert!(seen_by(&owner) && seen_by(&moved) && seen_by(&moved_again));
        assert!(!seen_by(&unrelated));
        let start = |id: &str| {
            set_proposal_goal_state_by_label(dir.path(), "Proposal A", "started", Some(id))
        };
        assert!(start(&unrelated).is_err());
        assert!(start(&moved_again).unwrap());
        assert!(!seen_by(&owner));
    }

    /// Labels repeat across the entries of a shared log. Settling "Proposal A"
    /// must settle this session's own, and never another session's.
    #[test]
    fn goal_and_question_updates_touch_only_this_sessions_proposal() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let entry = |origin: &str, status: &str| {
            format!(
                "## 2026-12-24 — goal handoff\n\nStatus: active\n{origin}\n\
                 ### Proposal A - Goal handoff [{status}]\n\
                 - Next Question: Ready?\n\
                 - Goal Condition: tests green\n\
                 - Goal State: pending\n\n"
            )
        };
        let theirs = entry("Origin Session: sess-owner\n", "active");
        let mine = entry("Origin Session: sess-mine\n", "active");
        let me = Some("sess-mine");

        write_canonical_discussion(dir.path(), &format!("# Discussions\n\n{theirs}{mine}"));
        assert!(set_proposal_goal_state_by_label(dir.path(), "Proposal A", "started", me).unwrap());
        assert_eq!(load_pending_goal(dir.path(), me).unwrap(), None);
        assert!(load_pending_goal(dir.path(), Some("sess-owner"))
            .unwrap()
            .is_some());
        assert!(clear_proposal_next_question(dir.path(), "Proposal A", me).unwrap());
        assert!(
            set_proposal_goal_pending_by_label(dir.path(), "Proposal A", "docs done", me).unwrap()
        );
        let written = read_canonical_discussion(dir.path());
        assert!(written.contains(&theirs), "{written}");
        assert!(written.contains("- Next Question:\n"), "{written}");
        assert_eq!(
            load_pending_goal(dir.path(), me)
                .unwrap()
                .map(|goal| goal.condition),
            Some("docs done".to_string())
        );

        // Only another session's proposal carries the label: refuse, unchanged.
        let only_theirs = format!("# Discussions\n\n{theirs}");
        write_canonical_discussion(dir.path(), &only_theirs);
        for refused in [
            set_proposal_goal_state_by_label(dir.path(), "Proposal A", "started", me),
            set_proposal_goal_pending_by_label(dir.path(), "Proposal A", "docs done", me),
            clear_proposal_next_question(dir.path(), "Proposal A", me),
        ] {
            assert_eq!(refused.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        }
        assert_eq!(read_canonical_discussion(dir.path()), only_theirs);

        // An entry that names no session stops everyone, so anyone settles it,
        // even beside an own proposal whose goal has already started.
        let settled = mine.replace("Goal State: pending", "Goal State: started");
        write_canonical_discussion(
            dir.path(),
            &format!("# Discussions\n\n{settled}{}", entry("", "chosen")),
        );
        assert!(set_proposal_goal_state_by_label(dir.path(), "Proposal A", "started", me).unwrap());
        assert_eq!(load_pending_goal(dir.path(), me).unwrap(), None);
    }

    /// hook-registration-ownership FR-052: an entry that names nobody holds
    /// nobody, and one opened without gwt names its conversation.
    #[test]
    fn stop_blocker_hands_over_who_opened_the_entry() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        write_canonical_discussion(dir.path(), active_canonical_discussion());
        assert_eq!(
            discussion_stop_blocker(dir.path(), opened_by("sess-any")).unwrap(),
            None
        );
        write_canonical_discussion(
            dir.path(),
            &active_canonical_discussion().replacen(
                "Status: active\n",
                "Status: active\nOrigin Conversation: talk-1\n",
                1,
            ),
        );
        let held = |mine: &str| {
            discussion_stop_blocker(dir.path(), |session, conversation| {
                assert_eq!(session, None);
                conversation == Some(mine)
            })
            .unwrap()
            .is_some()
        };
        assert!(held("talk-1"));
        assert!(!held("talk-2"));
    }

    #[test]
    fn goal_pending_rearms_state_even_when_condition_is_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(dir.path().join("gwt-home"));
        let discussion_path = dir.path().join(DISCUSSION_RELATIVE_PATH);
        std::fs::create_dir_all(discussion_path.parent().unwrap()).unwrap();
        std::fs::write(
            &discussion_path,
            "## Discussion TODO\n\n\
             ### Proposal A - Goal handoff [chosen]\n\
             - Summary: Action Bundle is approved.\n\
             - Goal Condition: tests green and verification handoff ready\n\
             - Goal State: failed(goal tool unavailable)\n",
        )
        .unwrap();

        assert!(set_proposal_goal_pending_by_label(
            dir.path(),
            "Proposal A",
            "tests green and verification handoff ready",
            None
        )
        .unwrap());

        let updated = read_canonical_discussion(dir.path());
        assert!(updated.contains("- Goal State: pending"), "{updated}");
        assert_eq!(
            load_pending_goal(dir.path(), None)
                .unwrap()
                .map(|goal| goal.condition),
            Some("tests green and verification handoff ready".to_string())
        );
    }
}
