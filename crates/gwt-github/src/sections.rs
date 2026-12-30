//! Section marker parser for SPEC-12 hybrid body/comment storage.
//!
//! This module is responsible for locating `<!-- artifact:NAME BEGIN -->` /
//! `<!-- artifact:NAME END -->` marker pairs inside an Issue body or comment
//! body, and returning the extracted section name and content in source order.
//! It also recognises the `part=N/M` suffix used when a single section has
//! been split across multiple comments to stay under the GitHub 65,536 byte
//! comment limit.

use std::{fmt, sync::LazyLock};

use regex::Regex;

/// Semantic-agnostic section identifier.
///
/// The parser does not interpret the section name; higher layers are free to
/// map strings such as `"spec"`, `"plan"`, `"contract/api.yaml"`, or
/// `"checklist/tdd.md"` onto domain-specific types.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct SectionName(pub String);

impl fmt::Display for SectionName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Part marker for a section split across multiple comments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionPart {
    /// 1-based part index.
    pub index: u32,
    /// Total number of parts for the section.
    pub total: u32,
}

/// A section extracted from a raw Issue body or comment body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedSection {
    pub name: SectionName,
    pub content: String,
    pub part: Option<SectionPart>,
}

/// Errors reported by the section parser.
#[derive(Debug, thiserror::Error)]
pub enum SectionParseError {
    /// A `BEGIN` marker was found with no matching `END`.
    #[error("section '{0}' has BEGIN without matching END")]
    UnterminatedSection(String),

    /// An `END` marker was found with no preceding `BEGIN`.
    #[error("section '{0}' has END without matching BEGIN")]
    UnmatchedEnd(String),

    /// The same section name appeared more than once at the same part
    /// position within a single input.
    #[error("section '{0}' appears more than once")]
    DuplicateSection(String),

    /// A marker had an unrecognised or inconsistent shape, such as a BEGIN
    /// that declares a part but the matching END does not.
    #[error("malformed marker: {0}")]
    MalformedMarker(String),
}

/// Parse an Issue body or comment body and return every section it contains
/// in source order.
pub fn extract_sections(text: &str) -> Result<Vec<ExtractedSection>, SectionParseError> {
    static BEGIN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?m)<!--\s*artifact:(?P<name>[A-Za-z0-9_./\-]+)\s+BEGIN(?:\s+part=(?P<idx>\d+)/(?P<total>\d+))?\s*-->",
        )
        .expect("valid begin regex")
    });
    static END: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?m)<!--\s*artifact:(?P<name>[A-Za-z0-9_./\-]+)\s+END(?:\s+part=(?P<idx>\d+)/(?P<total>\d+))?\s*-->",
        )
        .expect("valid end regex")
    });

    // Collect all markers with their positions in a single pass so we can walk
    // them in source order.
    #[derive(Debug)]
    enum Kind {
        Begin,
        End,
    }
    #[derive(Debug)]
    struct Marker<'a> {
        kind: Kind,
        name: &'a str,
        part: Option<SectionPart>,
        marker_start: usize,
        marker_end: usize,
    }

    let mut markers: Vec<Marker<'_>> = Vec::new();
    for cap in BEGIN.captures_iter(text) {
        let full = cap.get(0).expect("begin full match");
        let name = cap.name("name").expect("begin name").as_str();
        let part =
            match (cap.name("idx"), cap.name("total")) {
                (Some(i), Some(t)) => {
                    let index: u32 = i.as_str().parse().map_err(|_| {
                        SectionParseError::MalformedMarker(full.as_str().to_string())
                    })?;
                    let total: u32 = t.as_str().parse().map_err(|_| {
                        SectionParseError::MalformedMarker(full.as_str().to_string())
                    })?;
                    Some(SectionPart { index, total })
                }
                (None, None) => None,
                _ => {
                    return Err(SectionParseError::MalformedMarker(
                        full.as_str().to_string(),
                    ))
                }
            };
        markers.push(Marker {
            kind: Kind::Begin,
            name,
            part,
            marker_start: full.start(),
            marker_end: full.end(),
        });
    }
    for cap in END.captures_iter(text) {
        let full = cap.get(0).expect("end full match");
        let name = cap.name("name").expect("end name").as_str();
        let part =
            match (cap.name("idx"), cap.name("total")) {
                (Some(i), Some(t)) => {
                    let index: u32 = i.as_str().parse().map_err(|_| {
                        SectionParseError::MalformedMarker(full.as_str().to_string())
                    })?;
                    let total: u32 = t.as_str().parse().map_err(|_| {
                        SectionParseError::MalformedMarker(full.as_str().to_string())
                    })?;
                    Some(SectionPart { index, total })
                }
                (None, None) => None,
                _ => {
                    return Err(SectionParseError::MalformedMarker(
                        full.as_str().to_string(),
                    ))
                }
            };
        markers.push(Marker {
            kind: Kind::End,
            name,
            part,
            marker_start: full.start(),
            marker_end: full.end(),
        });
    }
    markers.sort_by_key(|m| m.marker_start);

    let mut out: Vec<ExtractedSection> = Vec::new();
    let mut iter = markers.into_iter().peekable();
    while let Some(marker) = iter.next() {
        match marker.kind {
            Kind::End => {
                return Err(SectionParseError::UnmatchedEnd(marker.name.to_string()));
            }
            Kind::Begin => {
                let begin_name = marker.name.to_string();
                let begin_part = marker.part.clone();
                let body_start = marker.marker_end;
                // The next marker in source order must be the matching END.
                let next = iter
                    .next()
                    .ok_or_else(|| SectionParseError::UnterminatedSection(begin_name.clone()))?;
                let end_marker = match next.kind {
                    Kind::End if next.name == begin_name => {
                        if next.part != begin_part {
                            return Err(SectionParseError::MalformedMarker(format!(
                                "BEGIN/END part mismatch for '{begin_name}'"
                            )));
                        }
                        next
                    }
                    Kind::End => {
                        return Err(SectionParseError::UnmatchedEnd(next.name.to_string()));
                    }
                    Kind::Begin => {
                        return Err(SectionParseError::MalformedMarker(format!(
                            "nested BEGIN for '{}' inside '{}'",
                            next.name, begin_name
                        )));
                    }
                };
                let body_end = end_marker.marker_start;
                let raw = &text[body_start..body_end];
                // Unmarked sections keep the legacy strip-all-edge-newlines
                // behavior. Part-marked sections (SPEC-3248 P7C / #3284)
                // strip exactly the one newline the writer places on each
                // side of the content, so a part may itself begin or end
                // with newlines and multipart content rejoins losslessly.
                let content = if begin_part.is_some() {
                    trim_exactly_one_newline(raw).to_string()
                } else {
                    trim_surrounding_newlines(raw).to_string()
                };
                // Duplicate detection: same name AND same part.
                let is_duplicate = out
                    .iter()
                    .any(|s| s.name.0 == begin_name && s.part == begin_part);
                if is_duplicate {
                    return Err(SectionParseError::DuplicateSection(begin_name));
                }
                out.push(ExtractedSection {
                    name: SectionName(begin_name),
                    content,
                    part: begin_part,
                });
            }
        }
    }
    Ok(out)
}

/// Strip exactly one leading and one trailing newline (`\n` or `\r\n`) —
/// the ones the multipart writer places around each part's content. Interior
/// and any additional edge newlines are content and must survive.
fn trim_exactly_one_newline(raw: &str) -> &str {
    let mut s = raw;
    if let Some(rest) = s.strip_prefix("\r\n") {
        s = rest;
    } else if let Some(rest) = s.strip_prefix('\n') {
        s = rest;
    }
    if let Some(rest) = s.strip_suffix("\r\n") {
        s = rest;
    } else if let Some(rest) = s.strip_suffix('\n') {
        s = rest;
    }
    s
}

/// Strip at most the leading/trailing newline characters from the section
/// body without touching interior whitespace. Shared with the writer side
/// (`spec_ops`) so canonical content matches what a later parse returns.
pub(crate) fn trim_surrounding_newlines(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    let mut start = 0usize;
    let mut end = bytes.len();
    // Strip leading \n and \r\n sequences.
    while start < end {
        match bytes[start] {
            b'\n' => start += 1,
            b'\r' if start + 1 < end && bytes[start + 1] == b'\n' => start += 2,
            _ => break,
        }
    }
    // Strip trailing \n and \r\n sequences.
    while end > start {
        match bytes[end - 1] {
            b'\n' => {
                end -= 1;
                if end > start && bytes[end - 1] == b'\r' {
                    end -= 1;
                }
            }
            _ => break,
        }
    }
    &raw[start..end]
}

/// Repair the one malformed shape a failed section write can leave behind: the
/// writer wrapped content that already carried its own marker pair, so the
/// artifact holds `BEGIN name / BEGIN name / … / END name / END name` and
/// [`extract_sections`] rejects it with `nested BEGIN`.
///
/// Keeps the outermost pair and drops the inner one, which preserves the
/// content byte for byte. Returns `None` whenever the text is not exactly that
/// shape, so a differently-broken artifact is left for a human rather than
/// rewritten on a guess.
pub fn repair_duplicated_markers(text: &str) -> Option<String> {
    let begin_re = Regex::new(
        r"(?m)^[ \t]*<!--\s*artifact:(?P<name>[A-Za-z0-9_./\-]+)\s+BEGIN\s*-->[ \t]*\r?\n?",
    )
    .expect("valid begin regex");
    let end_re = Regex::new(
        r"(?m)^[ \t]*<!--\s*artifact:(?P<name>[A-Za-z0-9_./\-]+)\s+END\s*-->[ \t]*\r?\n?",
    )
    .expect("valid end regex");

    let begins: Vec<_> = begin_re.captures_iter(text).collect();
    let ends: Vec<_> = end_re.captures_iter(text).collect();
    if begins.len() != 2 || ends.len() != 2 {
        return None;
    }

    // Both pairs must name the same section; anything else is a different bug.
    let name = begins[0].name("name")?.as_str();
    if begins[1].name("name")?.as_str() != name
        || ends[0].name("name")?.as_str() != name
        || ends[1].name("name")?.as_str() != name
    {
        return None;
    }

    let b0 = begins[0].get(0)?;
    let b1 = begins[1].get(0)?;
    let e0 = ends[0].get(0)?;
    let e1 = ends[1].get(0)?;

    // Require strict nesting in source order: BEGIN BEGIN … END END.
    if !(b0.start() < b1.start() && b1.end() <= e0.start() && e0.end() <= e1.start()) {
        return None;
    }

    // Drop the inner BEGIN and the inner END, keeping the outer pair.
    let mut repaired = String::with_capacity(text.len());
    repaired.push_str(&text[..b1.start()]);
    repaired.push_str(&text[b1.end()..e0.start()]);
    repaired.push_str(&text[e0.end()..]);
    Some(repaired)
}

#[cfg(test)]
mod repair_tests {
    use super::*;

    #[test]
    fn repairs_a_doubled_marker_pair_and_keeps_the_content() {
        let broken = "<!-- artifact:spec BEGIN -->\n<!-- artifact:spec BEGIN -->\n# Title\n\nbody\n<!-- artifact:spec END -->\n<!-- artifact:spec END -->\n";
        let repaired = repair_duplicated_markers(broken).expect("repairable");
        let sections = extract_sections(&repaired).expect("parses after repair");
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].name.0, "spec");
        assert_eq!(sections[0].content, "# Title\n\nbody");
    }

    #[test]
    fn leaves_a_well_formed_artifact_alone() {
        let ok = "<!-- artifact:spec BEGIN -->\nbody\n<!-- artifact:spec END -->\n";
        assert!(repair_duplicated_markers(ok).is_none());
    }

    #[test]
    fn refuses_when_the_two_pairs_name_different_sections() {
        let mixed = "<!-- artifact:spec BEGIN -->\n<!-- artifact:plan BEGIN -->\nbody\n<!-- artifact:plan END -->\n<!-- artifact:spec END -->\n";
        assert!(repair_duplicated_markers(mixed).is_none());
    }

    #[test]
    fn refuses_two_sibling_pairs_that_are_not_nested() {
        let siblings = "<!-- artifact:spec BEGIN -->\na\n<!-- artifact:spec END -->\n<!-- artifact:spec BEGIN -->\nb\n<!-- artifact:spec END -->\n";
        assert!(repair_duplicated_markers(siblings).is_none());
    }
}
