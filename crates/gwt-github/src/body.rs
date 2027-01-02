//! SpecBody: the composed view of an Issue body + its artifact comments.
//!
//! The [`SpecBody`] type is the in-memory representation that higher layers
//! manipulate. It bundles metadata parsed from the body header, the section
//! routing index map, and each section's raw markdown content (regardless of
//! whether the content physically lives in the body or a comment).

use std::{collections::BTreeMap, fmt, sync::LazyLock};

use regex::Regex;

use crate::sections::{
    extract_sections, trim_surrounding_newlines, ExtractedSection, SectionName, SectionParseError,
};

/// Metadata parsed from the body header (e.g. `<!-- gwt-spec id=2001 version=1 -->`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecMeta {
    /// Raw `id=` value from the header — an issue number or a symbolic ID
    /// used during creation.
    pub id: String,
    /// Body format version.
    pub version: u32,
}

/// Routing location for a section, captured in the body index map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SectionLocation {
    /// The section content is inlined in the Issue body.
    Body,
    /// The section content lives in one or more comments (by ID).
    Comments(Vec<u64>),
}

/// The body index map (`<!-- sections: ... -->`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SectionsIndex(pub BTreeMap<SectionName, SectionLocation>);

/// The fully-decoded [`SpecBody`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecBody {
    pub meta: SpecMeta,
    pub sections_index: SectionsIndex,
    pub sections: BTreeMap<SectionName, String>,
}

/// Errors reported by [`SpecBody::parse`].
#[derive(Debug, thiserror::Error)]
pub enum ParseError {
    #[error("missing gwt-spec header")]
    MissingHeader,
    #[error("missing sections index map")]
    MissingIndex,
    #[error("broken index map: {0}")]
    BrokenIndex(String),
    #[error(
        "comment for section '{section}' (comment:{comment_id}) not found in provided comments"
    )]
    MissingComment { section: String, comment_id: u64 },
    #[error("parts for section '{section}' are incomplete (expected {expected}, found {found})")]
    IncompleteParts {
        section: String,
        expected: u32,
        found: u32,
    },
    #[error(transparent)]
    Section(#[from] SectionParseError),
}

/// Input comment for [`SpecBody::parse`].
#[derive(Debug, Clone)]
pub struct Comment {
    pub id: u64,
    pub body: String,
}

/// Diagnose broken comment routing without assembling a [`SpecBody`].
///
/// Returns an empty string for a healthy index. Missing references and orphan
/// artifact parts are all reported, even when missing comments prevent parsing
/// the composed body. Malformed comments are reported without hiding findings
/// from other comments. This is read-only: orphan content is never adopted.
pub fn diagnose_index(body: &str, comments: &[Comment]) -> Result<String, ParseError> {
    let index = parse_index_map(body)?;
    let comment_map: BTreeMap<u64, &Comment> = comments.iter().map(|c| (c.id, c)).collect();
    let mut diagnostics = Vec::new();
    for (name, location) in &index.0 {
        if let SectionLocation::Comments(ids) = location {
            for id in ids {
                if !comment_map.contains_key(id) {
                    diagnostics.push(format!("missing: section={name} comment:{id}"));
                }
            }
        }
    }
    for comment in comments {
        let sections = match extract_sections(&comment.body) {
            Ok(sections) => sections,
            Err(error) => {
                diagnostics.push(format!("malformed: comment:{} {error}", comment.id));
                continue;
            }
        };
        for section in sections {
            let referenced = matches!(index.0.get(&section.name),
                Some(SectionLocation::Comments(ids)) if ids.contains(&comment.id));
            if !referenced {
                let part = section.part.map_or_else(
                    || "unmarked".to_string(),
                    |part| format!("{}/{}", part.index, part.total),
                );
                diagnostics.push(format!(
                    "orphan: section={} comment:{} part={part}",
                    section.name, comment.id
                ));
            }
        }
    }
    Ok(diagnostics.join("\n"))
}

impl SpecBody {
    /// Parse a body + comments snapshot into a [`SpecBody`].
    pub fn parse(body: &str, comments: &[Comment]) -> Result<Self, ParseError> {
        let legacy_id = legacy_spec_id(body);
        let meta = match (parse_header(body), legacy_id) {
            (Err(ParseError::MissingHeader), Some(id)) => {
                return match parse_index_map(body) {
                    Err(ParseError::MissingIndex) => Ok(Self::from_legacy(id, comments)),
                    Err(error) => Err(error),
                    Ok(_) => Err(ParseError::MissingHeader),
                };
            }
            (result, _) => result?,
        };
        let sections_index = parse_index_map(body)?;

        // Pre-index comments by id for O(1) lookup.
        let comment_map: BTreeMap<u64, &Comment> = comments.iter().map(|c| (c.id, c)).collect();

        // Assemble section content according to the index map.
        let mut sections: BTreeMap<SectionName, String> = BTreeMap::new();

        // First, extract any body-resident sections.
        let body_sections = extract_sections(body)?;
        let body_section_map: BTreeMap<SectionName, String> = body_sections
            .into_iter()
            .map(|s| (s.name, s.content))
            .collect();

        for (name, location) in &sections_index.0 {
            match location {
                SectionLocation::Body => {
                    if let Some(content) = body_section_map.get(name) {
                        sections.insert(name.clone(), content.clone());
                    } else {
                        // Body-resident but marker missing: treat as empty.
                        sections.insert(name.clone(), String::new());
                    }
                }
                SectionLocation::Comments(ids) => {
                    // Concatenate content from each referenced comment in order.
                    let mut chunks: Vec<(Option<crate::sections::SectionPart>, String)> =
                        Vec::new();
                    for &cid in ids {
                        let comment =
                            comment_map
                                .get(&cid)
                                .ok_or_else(|| ParseError::MissingComment {
                                    section: name.0.clone(),
                                    comment_id: cid,
                                })?;
                        let sections = match legacy_id.and_then(|_| legacy_artifact(&comment.body))
                        {
                            Some(section) => vec![section],
                            None => extract_sections(&comment.body)?,
                        };
                        let matching =
                            sections
                                .into_iter()
                                .find(|s| &s.name == name)
                                .ok_or_else(|| {
                                    ParseError::BrokenIndex(format!(
                                        "comment {} does not contain section '{}'",
                                        cid, name.0
                                    ))
                                })?;
                        chunks.push((matching.part, matching.content));
                    }
                    validate_split_chunks(name, &chunks)?;
                    let mut chunks: Vec<(u32, String)> = chunks
                        .into_iter()
                        .map(|(part, content)| (part.map(|p| p.index).unwrap_or(1), content))
                        .collect();
                    chunks.sort_by_key(|(i, _)| *i);
                    let joined = chunks
                        .into_iter()
                        .map(|(_, c)| c)
                        .collect::<Vec<_>>()
                        .join("\n");
                    sections.insert(name.clone(), joined);
                }
            }
        }

        Ok(SpecBody {
            meta,
            sections_index,
            sections,
        })
    }

    fn from_legacy(id: &str, comments: &[Comment]) -> Self {
        let mut latest = BTreeMap::new();
        for comment in comments {
            if let Some(section) = legacy_artifact(&comment.body) {
                let entry = latest
                    .entry(section.name)
                    .or_insert_with(|| (comment.id, String::new()));
                if comment.id >= entry.0 {
                    *entry = (comment.id, section.content);
                }
            }
        }
        let mut sections_index = SectionsIndex::default();
        let mut sections = BTreeMap::new();
        for (name, (id, content)) in latest {
            sections_index
                .0
                .insert(name.clone(), SectionLocation::Comments(vec![id]));
            sections.insert(name, content);
        }
        Self {
            meta: SpecMeta {
                id: id.into(),
                version: 1,
            },
            sections_index,
            sections,
        }
    }

    /// Replace (or insert) a section's raw content.
    ///
    /// Other sections are not touched. The routing index is not recomputed
    /// here — callers must run [`crate::routing::decide_routing`] if they
    /// need to re-evaluate body/comment placement after the edit.
    pub fn splice(&mut self, section: SectionName, content: String) {
        self.sections.insert(section, content);
    }
}

impl fmt::Display for SpecMeta {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "gwt-spec id={} version={}", self.id, self.version)
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

pub(crate) fn legacy_spec_id(body: &str) -> Option<&str> {
    let id = body
        .trim_start()
        .lines()
        .next()?
        .strip_prefix("<!-- GWT_SPEC_ID:")?
        .strip_suffix(" -->")?;
    let number = id.strip_prefix('#').or_else(|| id.strip_prefix("SPEC-"))?;
    number.parse::<u64>().ok()?;
    Some(id.strip_prefix('#').unwrap_or(id))
}

pub(crate) fn legacy_artifact(body: &str) -> Option<ExtractedSection> {
    let (marker, content) = body.trim_start().split_once('\n')?;
    let artifact = marker
        .trim_end_matches('\r')
        .strip_prefix("<!-- GWT_SPEC_ARTIFACT:")?
        .strip_suffix(" -->")?;
    let (kind, path) = artifact.split_once(':')?;
    if path.is_empty()
        || !path
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_./-".contains(&byte))
    {
        return None;
    }
    let name = match kind {
        "doc" => path.strip_suffix(".md")?.to_string(),
        "checklist" | "contract" => format!("{kind}/{path}"),
        _ => return None,
    };
    if name.is_empty() {
        return None;
    }
    let content = content
        .split_once('\n')
        .filter(|(label, _)| label.trim_end_matches('\r') == artifact)
        .map_or(content, |(_, payload)| payload);
    Some(ExtractedSection {
        name: SectionName(name),
        content: trim_surrounding_newlines(content).into(),
        part: None,
    })
}

/// Fail-closed validation for sections split across comments (SPEC-3248 P7C
/// / #3284). A section whose chunks carry `part=N/M` markers must be
/// structurally complete: every chunk marked, one consistent total, exactly
/// the indices `1..=total` present once each, and exactly `total` referenced
/// comments. Unmarked multi-comment sections (the legacy layout) are joined
/// without part validation, preserving backward compatibility.
fn validate_split_chunks(
    name: &SectionName,
    chunks: &[(Option<crate::sections::SectionPart>, String)],
) -> Result<(), ParseError> {
    let marked = chunks.iter().filter(|(p, _)| p.is_some()).count();
    if marked == 0 {
        return Ok(());
    }
    if marked != chunks.len() {
        return Err(ParseError::BrokenIndex(format!(
            "section '{}' mixes part-marked and unmarked comments",
            name.0
        )));
    }
    let total = chunks[0].0.as_ref().map(|p| p.total).unwrap_or(0);
    if total == 0 {
        return Err(ParseError::BrokenIndex(format!(
            "section '{}' declares a zero part total",
            name.0
        )));
    }
    for (part, _) in chunks {
        let part = part.as_ref().expect("all chunks marked");
        if part.total != total {
            return Err(ParseError::BrokenIndex(format!(
                "section '{}' has inconsistent part totals ({} vs {})",
                name.0, part.total, total
            )));
        }
    }
    if chunks.len() != total as usize {
        return Err(ParseError::IncompleteParts {
            section: name.0.clone(),
            expected: total,
            found: chunks.len() as u32,
        });
    }
    let mut seen: Vec<u32> = chunks
        .iter()
        .map(|(p, _)| p.as_ref().expect("all chunks marked").index)
        .collect();
    seen.sort_unstable();
    let expected: Vec<u32> = (1..=total).collect();
    if seen != expected {
        return Err(ParseError::IncompleteParts {
            section: name.0.clone(),
            expected: total,
            found: seen.iter().collect::<std::collections::BTreeSet<_>>().len() as u32,
        });
    }
    Ok(())
}

static HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"<!--\s*gwt-spec\s+id=(?P<id>\S+)\s+version=(?P<version>\d+)\s*-->")
        .expect("valid header regex")
});
/// Identify section-managed Issues independently of repository labels.
/// A malformed section index still belongs to the existing repair path.
pub fn is_spec_body(body: &str) -> bool {
    let body = body.trim_start();
    legacy_spec_id(body).is_some() || HEADER.find(body).is_some_and(|m| m.start() == 0)
}

pub(crate) fn parse_header(body: &str) -> Result<SpecMeta, ParseError> {
    let caps = HEADER.captures(body).ok_or(ParseError::MissingHeader)?;
    let id = caps.name("id").unwrap().as_str().to_string();
    let version: u32 = caps
        .name("version")
        .unwrap()
        .as_str()
        .parse()
        .map_err(|e: std::num::ParseIntError| ParseError::BrokenIndex(e.to_string()))?;
    Ok(SpecMeta { id, version })
}

pub(crate) fn parse_index_map(body: &str) -> Result<SectionsIndex, ParseError> {
    parse_index(body, false)
}

/// Determine references for cleanup only when the index is unambiguous.
pub(crate) fn parse_index_map_for_cleanup(body: &str) -> Result<SectionsIndex, ParseError> {
    parse_index(body, true)
}

fn parse_index(body: &str, require_unique: bool) -> Result<SectionsIndex, ParseError> {
    static INDEX_START: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"<!--\s*sections:").expect("valid index opening regex"));
    let mut starts = INDEX_START.find_iter(body);
    let start = starts.next().ok_or(ParseError::MissingIndex)?;
    if require_unique && starts.next().is_some() {
        return Err(ParseError::BrokenIndex("multiple index blocks".into()));
    }
    let (entries, _) = body[start.end()..]
        .split_once("-->")
        .ok_or(ParseError::MissingIndex)?;
    let raw_entries = entries.trim();

    let mut index = SectionsIndex::default();
    for (lineno, line) in raw_entries.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (name, value) = line.split_once('=').ok_or_else(|| {
            ParseError::BrokenIndex(format!("line {}: '{}' missing '='", lineno + 1, line))
        })?;
        let name = SectionName(name.trim().to_string());
        let value = value.trim();
        let location = if value == "body" {
            SectionLocation::Body
        } else {
            // Expect one or more `comment:<id>` entries separated by commas.
            let mut ids: Vec<u64> = Vec::new();
            for part in value.split(',') {
                let part = part.trim();
                let id_str = part.strip_prefix("comment:").ok_or_else(|| {
                    ParseError::BrokenIndex(format!(
                        "line {}: expected 'body' or 'comment:<id>', got '{}'",
                        lineno + 1,
                        part
                    ))
                })?;
                let id: u64 = id_str.parse().map_err(|_| {
                    ParseError::BrokenIndex(format!(
                        "line {}: invalid comment id '{}'",
                        lineno + 1,
                        id_str
                    ))
                })?;
                ids.push(id);
            }
            SectionLocation::Comments(ids)
        };
        if index.0.insert(name, location).is_some() && require_unique {
            return Err(ParseError::BrokenIndex(format!(
                "duplicate row on line {}",
                lineno + 1
            )));
        }
    }
    Ok(index)
}
