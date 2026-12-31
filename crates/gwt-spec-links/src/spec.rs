//! One specification, whichever form its file has (spec-management FR-001,
//! FR-003).

use std::collections::BTreeMap;

use crate::spec_file::{id_of_path, is_json, read_json, Header};

/// A specification as its file has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    pub id: String,
    pub title: String,
    pub path: String,
    pub version: u64,
    /// `false` once the specification is retired.
    pub current: bool,
    pub issues: Vec<u64>,
    pub supersedes_issues: Vec<u64>,
    /// Every criterion and invariant with its text, white space folded.
    pub criteria: BTreeMap<String, String>,
}

/// Reads a specification. `None` when the path is not the place of one, or the
/// file does not carry the ID of its name.
pub fn parse(path: &str, text: &str) -> Option<Spec> {
    let id = id_of_path(path)?;
    if is_json(path) {
        let (header, body) = read_json(text).ok()?;
        return (header.id == id).then(|| made(path, header, &body));
    }
    let (fields, body) = front_matter(text)?;
    let header = header_of(&fields);
    (header.id == id).then(|| made(path, header, body))
}

fn made(path: &str, header: Header, body: &str) -> Spec {
    Spec {
        id: header.id,
        title: header.title,
        path: path.to_string(),
        version: header.version,
        current: header.status != "retired",
        issues: header.issues,
        supersedes_issues: header.supersedes_issues,
        criteria: criteria(body),
    }
}

/// The header of a Markdown specification. What is not there is empty, as the
/// files of other projects leave some of it out.
pub(crate) fn header_of(fields: &BTreeMap<String, Vec<String>>) -> Header {
    let list = |key: &str| fields.get(key).cloned().unwrap_or_default();
    let one = |key: &str| list(key).into_iter().next().unwrap_or_default();
    let number = |key: &str| one(key).parse().unwrap_or_default();
    let numbers = |key: &str| {
        list(key)
            .iter()
            .filter_map(|value| value.parse().ok())
            .collect()
    };
    Header {
        id: one("id"),
        title: one("title"),
        area: one("area"),
        version: number("version"),
        revision: number("revision"),
        status: one("status"),
        depends_on: list("depends_on"),
        issues: numbers("issues"),
        supersedes_issues: numbers("supersedes_issues"),
    }
}

fn unquote(value: &str) -> String {
    let value = value.trim();
    let inner = ['"', '\'']
        .iter()
        .find_map(|quote| value.strip_prefix(*quote)?.strip_suffix(*quote));
    inner.unwrap_or(value).to_string()
}

pub(crate) fn front_matter(text: &str) -> Option<(BTreeMap<String, Vec<String>>, &str)> {
    let rest = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))?;
    let end = rest.find("\n---")?;
    let body = rest[end + 4..].trim_start_matches(['\r', '\n']);
    let mut fields: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut last = String::new();
    for line in rest[..end].lines() {
        if let Some(item) = line.trim_start().strip_prefix("- ") {
            if line.starts_with(' ') || !last.is_empty() {
                fields.entry(last.clone()).or_default().push(unquote(item));
            }
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        last = key.trim().to_string();
        let value = value.trim();
        let values = match value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
            Some(list) => list
                .split(',')
                .map(unquote)
                .filter(|item| !item.is_empty())
                .collect(),
            None if value.is_empty() => Vec::new(),
            None => vec![unquote(value)],
        };
        fields.insert(last.clone(), values);
    }
    Some((fields, body))
}

/// The lines of a Markdown body outside its code blocks.
pub(crate) fn prose(body: &str) -> impl Iterator<Item = &str> {
    let mut fenced = false;
    body.lines().filter(move |line| {
        let start = line.trim_start();
        let fence = start.starts_with("```") || start.starts_with("~~~");
        if fence {
            fenced = !fenced;
        }
        !fence && !fenced
    })
}

fn criteria(body: &str) -> BTreeMap<String, String> {
    let mut found: BTreeMap<String, String> = BTreeMap::new();
    let mut open: Option<String> = None;
    for line in prose(body) {
        if let Some(id) = definition(line) {
            found.entry(id.to_string()).or_default();
            open = Some(id.to_string());
        } else if line.starts_with('#') || (line.starts_with(['-', '*']) && !line.is_empty()) {
            open = None;
        }
        if let Some(text) = open.as_ref().and_then(|id| found.get_mut(id)) {
            for word in line.split_whitespace() {
                if !text.is_empty() {
                    text.push(' ');
                }
                text.push_str(word);
            }
        }
    }
    found
}

/// The ID a list item defines: `- **FR-001**:`, `- **FR-001（title）**` or
/// `- FR-001:`.
fn definition(line: &str) -> Option<&str> {
    let item = line.trim_start();
    let item = item
        .strip_prefix("- ")
        .or_else(|| item.strip_prefix("* "))?;
    let item = item.trim_start();
    let (bold, item) = match item.strip_prefix("**") {
        Some(rest) => (true, rest),
        None => (false, item),
    };
    let id = criterion(item)?;
    let next = item[id.len()..].trim_start();
    let defines = if bold {
        next.starts_with("**") || next.starts_with(['（', '(', ':', '：'])
    } else {
        next.starts_with([':', '：'])
    };
    defines.then_some(id)
}

/// The criterion ID a text starts with.
pub(crate) fn criterion(text: &str) -> Option<&str> {
    let kind = ["FR-", "AC-", "NFR-", "NF-", "INV-"]
        .into_iter()
        .find(|kind| text.starts_with(kind))?;
    let rest = &text[kind.len()..];
    if !rest.starts_with(|c: char| c.is_ascii_alphanumeric()) {
        return None;
    }
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .unwrap_or(rest.len());
    Some(text[..kind.len() + end].trim_end_matches('-'))
}
