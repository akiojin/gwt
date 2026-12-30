//! The specifications that comments of the code name.
//!
//! A comment says why the code is as it is, so it names the criterion the
//! code keeps: `launch-resolver FR-012`, `specs/core/scheduler.md FR-040` or,
//! from the time specifications were Issues, `SPEC #2359 FR-563`. That is the
//! link this crate reads. It moves with the code and nobody keeps a table.

use std::collections::BTreeSet;

use crate::spec::criterion;

/// What a comment names before a criterion.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Subject {
    /// A specification, by its ID or its path.
    Spec(String),
    /// `SPEC #2359`: an Issue that held a specification.
    SpecIssue(u64),
    /// `Issue #4520`: its criteria are its own unless a specification took
    /// them over.
    Issue(u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    /// From 1.
    pub line: usize,
    pub subject: Subject,
    pub criterion: Option<String>,
}

/// How comments of a file start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Comments {
    Slashes,
    Hash,
    Markup,
}

fn comments_of(path: &str) -> Option<Comments> {
    let name = path.rsplit('/').next()?;
    let (_, extension) = name.rsplit_once('.')?;
    match extension {
        "rs" | "js" | "mjs" | "cjs" | "jsx" | "ts" | "tsx" | "css" | "scss" | "go" | "java"
        | "kt" | "kts" | "swift" | "c" | "h" | "cc" | "cpp" | "hpp" | "cs" | "php" | "scala"
        | "dart" | "proto" | "zig" => Some(Comments::Slashes),
        "py" | "sh" | "bash" | "zsh" | "ps1" | "rb" | "yml" | "yaml" | "toml" | "ex" | "exs"
        | "pl" | "r" => Some(Comments::Hash),
        "html" | "vue" | "svelte" | "xml" => Some(Comments::Markup),
        _ => None,
    }
}

/// Whether comments of this file are read.
pub fn is_read(path: &str) -> bool {
    comments_of(path).is_some()
}

/// The comment on a line, and whether the line holds nothing else.
fn comment(kind: Comments, line: &str) -> Option<(&str, bool)> {
    let start = line.trim_start();
    let whole = match kind {
        Comments::Slashes => {
            start.starts_with("//")
                || start.starts_with("/*")
                || start.starts_with("{/*")
                || start.starts_with("*/")
                || start == "*"
                || start.starts_with("* ")
        }
        Comments::Hash => start.starts_with('#'),
        Comments::Markup => start.starts_with("<!--"),
    };
    if whole {
        return Some((start, true));
    }
    let after = match kind {
        Comments::Slashes => " // ",
        Comments::Hash => " # ",
        Comments::Markup => "<!--",
    };
    line.find(after).map(|at| (&line[at..], false))
}

/// Whether a line is empty or only a comment, so that a change to it changes
/// nothing the program does.
pub(crate) fn says_nothing(path: &str, line: &str) -> bool {
    line.trim().is_empty()
        || comments_of(path)
            .and_then(|kind| comment(kind, line))
            .is_some_and(|(_, whole)| whole)
}

/// Every specification and criterion the comments of a file name. A subject
/// holds until the comment ends, so `FR-003 / AC-004` after one name are both
/// of that name.
pub fn references(path: &str, text: &str, known: &BTreeSet<&str>) -> Vec<Reference> {
    let Some(kind) = comments_of(path) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let mut subject: Option<Subject> = None;
    for (index, line) in text.lines().enumerate() {
        let Some((comment, whole)) = comment(kind, line) else {
            subject = None;
            continue;
        };
        if !whole {
            subject = None;
        }
        read_comment(comment, index + 1, known, &mut subject, &mut found);
        if !whole {
            subject = None;
        }
    }
    found
}

/// The criteria of `known` specifications that the sentences of a text name,
/// each with its specification right before it on the same line:
/// `logs-window FR-015・AC-011`.
pub fn named_in_prose(text: &str, known: &BTreeSet<&str>) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for line in crate::spec::prose(text) {
        read_comment(line, 0, known, &mut None, &mut found);
    }
    found
        .into_iter()
        .filter_map(
            |reference: Reference| match (reference.subject, reference.criterion) {
                (Subject::Spec(spec), Some(criterion)) => Some((spec, criterion)),
                _ => None,
            },
        )
        .collect()
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '#')
}

fn read_comment(
    comment: &str,
    line: usize,
    known: &BTreeSet<&str>,
    subject: &mut Option<Subject>,
    found: &mut Vec<Reference>,
) {
    let mut words = Vec::new();
    let mut rest = comment;
    while let Some(start) = rest.find(is_word) {
        let after = &rest[start..];
        let end = after.find(|c| !is_word(c)).unwrap_or(after.len());
        let before = rest[..start].chars().next_back();
        words.push((before, &after[..end]));
        rest = &after[end..];
    }
    let mut last: Option<String> = None;
    for (index, (before, raw)) in words.iter().enumerate() {
        let word = raw.trim_matches(|c| matches!(c, '.' | '/' | '-' | '_'));
        if let Some(first) = criterion(word) {
            // One word can hold a range or a list: `FR-001..FR-004`.
            let mut parts = word.split(['.', '/']).filter(|part| !part.is_empty());
            let range = word.contains("..") || *before == Some('〜') || *before == Some('～');
            let from = if range && last.is_some() && !word.contains("..") {
                last.take()
            } else {
                None
            };
            for part in std::iter::once(first).chain(parts.by_ref().skip(1)) {
                let Some(id) = criterion(part) else { continue };
                let between = match (&last, &from) {
                    (_, Some(from)) => Some(from.as_str()),
                    (Some(last), None) if word.contains("..") && part != first => {
                        Some(last.as_str())
                    }
                    _ => None,
                };
                let ids = between
                    .and_then(|from| expand(from, id))
                    .unwrap_or_else(|| vec![id.to_string()]);
                last = Some(id.to_string());
                if let Some(subject) = subject.as_ref() {
                    found.extend(ids.into_iter().map(|id| Reference {
                        line,
                        subject: subject.clone(),
                        criterion: Some(id),
                    }));
                }
            }
            continue;
        }
        last = None;
        let next = words.get(index + 1).map(|(_, word)| *word);
        if let Some(named) = named_subject(word, next, known) {
            let by_name = matches!(&named, Subject::Spec(_)) && !word.contains('/');
            // `scheduler` alone is a word of the language. With a criterion
            // behind it, it is the specification.
            if by_name && next.and_then(criterion).is_none() {
                continue;
            }
            if !by_name {
                found.push(Reference {
                    line,
                    subject: named.clone(),
                    criterion: None,
                });
            }
            *subject = Some(named);
        }
    }
}

fn named_subject(word: &str, next: Option<&str>, known: &BTreeSet<&str>) -> Option<Subject> {
    let number = |text: &str| -> Option<u64> {
        let digits = text.trim_start_matches('#');
        let end = digits
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(digits.len());
        (end >= 3 && digits[end..].chars().all(|c| matches!(c, '.' | '/' | '-')))
            .then(|| digits[..end].parse().ok())
            .flatten()
    };
    if let Some(at) = word.find("specs/") {
        if let Some(id) = crate::spec_file::id_of_path(&word[at..]) {
            return Some(Subject::Spec(id.to_string()));
        }
    }
    if known.contains(word) {
        return Some(Subject::Spec(word.to_string()));
    }
    if let Some(rest) = word.strip_prefix("SPEC-") {
        return number(rest).map(Subject::SpecIssue);
    }
    match word {
        "SPEC" => next.and_then(number).map(Subject::SpecIssue),
        "Issue" | "Issues" => next.and_then(number).map(Subject::Issue),
        _ => None,
    }
}

/// `FR-021` to `FR-024`, both included. Longer than 200 is not a range anyone
/// wrote.
fn expand(from: &str, to: &str) -> Option<Vec<String>> {
    let split = |id: &str| -> Option<(String, u32, usize)> {
        let (kind, number) = id.rsplit_once('-')?;
        Some((kind.to_string(), number.parse().ok()?, number.len()))
    };
    let (kind, first, width) = split(from)?;
    let (other, last, _) = split(to)?;
    if kind != other || last <= first || last - first > 200 {
        return None;
    }
    Some(
        (first..=last)
            .map(|number| format!("{kind}-{number:0width$}"))
            .collect(),
    )
}
