//! A Markdown specification as JSON (spec-management FR-060).
//!
//! Nothing is judged and nothing is dropped: written out again, the JSON has
//! the words of the file it came from, in their order.

use serde_json::{json, Map, Value};

use crate::{
    spec::{front_matter, header_of},
    spec_file::{format, id_of_path, read_json},
};

/// The JSON file of a Markdown specification.
pub fn to_json(path: &str, text: &str) -> Result<String, String> {
    let id = id_of_path(path).ok_or("the path is not that of a specification")?;
    let (fields, body) = front_matter(text).ok_or("the file does not start with a header")?;
    let header = header_of(&fields);
    if header.id != id {
        return Err(format!("the header says `{}`", header.id));
    }
    // A key JSON has no place for, or a number that is none, would be lost.
    let kept = |key: &str| match key {
        "id" | "title" | "area" | "status" | "depends_on" => usize::MAX,
        "version" | "revision" => fields[key]
            .iter()
            .filter(|value| value.parse::<u64>().is_ok())
            .count(),
        "issues" => header.issues.len(),
        "supersedes_issues" => header.supersedes_issues.len(),
        _ => 0,
    };
    if let Some((key, _)) = fields.iter().find(|(key, values)| values.len() > kept(key)) {
        return Err(format!("the header's `{key}` has no place in the JSON"));
    }
    let mut intro = Vec::new();
    let mut sections: Vec<(String, Vec<&str>)> = Vec::new();
    let mut fence = None;
    for line in body.lines() {
        let fenced = holds(&mut fence, line);
        match (line.strip_prefix("## "), sections.last_mut()) {
            (Some(heading), _) if !fenced => {
                sections.push((heading.trim().to_string(), Vec::new()))
            }
            (_, Some((_, lines))) => lines.push(line),
            (_, None) => intro.push(line),
        }
    }
    let sections: Vec<Value> = sections
        .iter()
        .map(|(heading, lines)| {
            let history = heading == "変更履歴";
            json!({ "heading": heading, "entries": entries(lines, history) })
        })
        .collect();
    let json = format(&json!({
        "id": header.id,
        "title": header.title,
        "area": header.area,
        "version": header.version,
        "revision": header.revision,
        "status": header.status,
        "depends_on": header.depends_on,
        "issues": header.issues,
        "supersedes_issues": header.supersedes_issues,
        "intro": entries(&intro, false),
        "sections": sections,
    }))?;
    // The words are compared before anyone gives up the file they came from.
    let words = |text: &str| -> String {
        let marks = "-*:：（）()—";
        let kept = |c: &char| !c.is_whitespace() && !marks.contains(*c);
        text.chars().filter(kept).collect()
    };
    if words(&read_json(&json)?.1) != words(body) {
        return Err("the JSON does not have the same words".to_string());
    }
    Ok(json)
}

/// Whether a line is part of a fenced block, its fences included.
fn holds(fence: &mut Option<&'static str>, line: &str) -> bool {
    let start = line.trim_start();
    match *fence {
        Some(open) => {
            if start.starts_with(open) {
                *fence = None;
            }
            true
        }
        None => {
            *fence = ["```", "~~~"]
                .into_iter()
                .find(|mark| start.starts_with(mark));
            fence.is_some()
        }
    }
}

fn bullet(line: &str) -> Option<&str> {
    line.strip_prefix("- ").or_else(|| line.strip_prefix("* "))
}

fn entries(lines: &[&str], history: bool) -> Vec<Value> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        let line = lines[at];
        if line.trim().is_empty() {
            at += 1;
        } else if let Some(group) = line.strip_prefix("### ") {
            found.push(json!({ "group": group.trim() }));
            at += 1;
        } else if let Some(first) = bullet(line) {
            let mut fence = None;
            holds(&mut fence, first);
            let mut end = at + 1;
            while let Some(next) = lines.get(end) {
                let inside = fence.is_some() || next.starts_with([' ', '\t']);
                // A blank line stays in the item when the item goes on.
                let goes_on = next.trim().is_empty()
                    && lines[end..]
                        .iter()
                        .find(|line| !line.trim().is_empty())
                        .is_some_and(|line| line.starts_with([' ', '\t']));
                if !(inside || goes_on) {
                    break;
                }
                holds(&mut fence, next);
                end += 1;
            }
            let mut text = first.trim_end().to_string();
            for line in &lines[at + 1..end] {
                text.push('\n');
                text.push_str(line.strip_prefix("  ").unwrap_or(line).trim_end());
            }
            found.push(item(&text, history));
            at = end;
        } else {
            let mut fence = None;
            let mut end = at;
            while let Some(next) = lines.get(end) {
                let other = next.trim().is_empty()
                    || next.starts_with("### ")
                    || (end > at && bullet(next).is_some());
                if fence.is_none() && other {
                    break;
                }
                holds(&mut fence, next);
                end += 1;
            }
            let text: Vec<&str> = lines[at..end].iter().map(|line| line.trim_end()).collect();
            found.push(json!({ "text": text.join("\n") }));
            at = end;
        }
    }
    found
}

fn item(text: &str, history: bool) -> Value {
    if let Some(entry) = history.then(|| version(text)).flatten() {
        return entry;
    }
    rule(text).unwrap_or_else(|| json!({ "item": text }))
}

/// `v12 r1（2026-12-30）：…`
fn version(text: &str) -> Option<Value> {
    let number = |text: &str| -> Option<(u64, usize)> {
        let end = text
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(text.len());
        Some((text[..end].parse().ok()?, end))
    };
    let after = text.strip_prefix('v')?;
    let (version, end) = number(after)?;
    let rest = &after[end..];
    let mut entry = Map::from_iter([("version".to_string(), json!(version))]);
    let revision = rest.strip_prefix(" r").and_then(|rest| {
        let (revision, end) = number(rest)?;
        Some((revision, &rest[end..]))
    });
    let rest = match revision {
        Some((revision, rest)) => {
            entry.insert("revision".to_string(), json!(revision));
            rest
        }
        None => rest,
    };
    if !rest.starts_with(['（', '(', ':', '：', ' ']) {
        return None;
    }
    entry.insert("text".to_string(), json!(rest));
    Some(Value::Object(entry))
}

/// The label in brackets that a text starts with, and what follows it.
fn label(text: &str) -> Option<(&str, &str)> {
    let mut depth = 0;
    if !text.starts_with(['（', '(']) {
        return None;
    }
    for (at, c) in text.char_indices() {
        match c {
            '（' | '(' => depth += 1,
            '）' | ')' => depth -= 1,
            '\n' => return None,
            _ => {}
        }
        if depth == 0 {
            let first = text.chars().next().map_or(0, char::len_utf8);
            return Some((&text[first..at], &text[at + c.len_utf8()..]));
        }
    }
    None
}

/// The number a rule starts with: of a criterion, or any that is written like
/// one, such as `US-3` or `AS-PM-RUN-001`.
fn number(text: &str) -> Option<&str> {
    let end = text
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '.')))
        .unwrap_or(text.len());
    let id = text[..end].trim_end_matches(['-', '.']);
    let (kind, rest) = id.split_once('-')?;
    let criterion = matches!(kind, "FR" | "AC" | "NF" | "NFR" | "INV" | "AS");
    let written = kind.chars().all(|c| c.is_ascii_uppercase()) && !kind.is_empty();
    let numbered = rest.contains(|c: char| c.is_ascii_digit());
    (!rest.is_empty() && written && (criterion || numbered)).then_some(id)
}

/// `**FR-001（title）**（source）: text` in every way the files have it.
fn rule(text: &str) -> Option<Value> {
    let bold = text.strip_prefix("**");
    let start = bold.unwrap_or(text);
    let id = number(start)?;
    let mut rest = &start[id.len()..];
    // `FR-001〜FR-012` and `AC-9'` are not one number.
    if !rest.starts_with([':', '：', ' ', '（', '(', '*']) {
        return None;
    }
    let mut entry = Map::from_iter([("id".to_string(), json!(id))]);
    let colon = |text: &str| text.starts_with([':', '：']);
    let trimmed = |text: &'_ str| -> usize {
        text.len() - text.trim_start_matches([':', '：']).trim_start().len()
    };
    let mut closed = false;
    if bold.is_some() {
        if let Some((title, after)) = label(rest.trim_start()) {
            let after = after.trim_start();
            if after.starts_with("**") || colon(after) {
                entry.insert("title".to_string(), json!(title));
                rest = after;
            }
        }
        // `**FR-010 — title**`
        if let Some((title, after)) = rest
            .strip_prefix(" — ")
            .and_then(|rest| rest.split_once("**"))
        {
            entry.insert("title".to_string(), json!(title));
            rest = &rest[rest.len() - after.len() - 2..];
        }
        // `**FR-001:** text`; anything else inside the bold is text.
        if colon(rest) {
            rest = &rest[trimmed(rest)..];
            closed = true;
        }
        rest = rest.strip_prefix("**")?;
    }
    if !closed {
        let mut labels = Vec::new();
        let mut after = rest.trim_start();
        while let Some((name, next)) = label(after) {
            labels.push(name);
            after = next.trim_start();
        }
        if colon(after) && labels.len() <= 2 {
            let keys: &[&str] = match (bold.is_some(), labels.len()) {
                (true, 0..=1) => &["source"],
                (false, _) => &["title", "source"],
                _ => return None,
            };
            for (key, name) in keys.iter().zip(labels) {
                entry.insert((*key).to_string(), json!(name));
            }
            rest = after;
        } else if bold.is_none() {
            return None;
        }
    }
    let words = &rest[trimmed(rest)..];
    entry.insert("text".to_string(), json!(words));
    if let Some(status) = status(&entry, words) {
        entry.insert("status".to_string(), json!(status));
        let successors = successors(words);
        if !successors.is_empty() {
            entry.insert("replaced_by".to_string(), json!(successors));
        }
    }
    Some(Value::Object(entry))
}

/// The rules named behind 「後継は」: `FR-075`, or `other-spec FR-010`.
fn successors(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for named in text.split("後継は").skip(1) {
        let end = named.find(['。', '\n']).unwrap_or(named.len());
        let mut spec = "";
        for word in named[..end].split(|c: char| !(c.is_ascii_alphanumeric() || "-_./".contains(c)))
        {
            let word = word.trim_matches(['.', '/']);
            if let Some(id) = number(word).filter(|id| *id == word) {
                found.push(format!("{spec} {id}").trim().to_string());
            } else if let Some(id) = id_of_path(word) {
                spec = id;
            }
        }
    }
    found
}

/// The state a rule gives itself in the words the files use for it. A rule of
/// which only a part is retired is still a rule.
fn status(entry: &Map<String, Value>, text: &str) -> Option<&'static str> {
    let title = entry
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let start = text.trim_start_matches(['*', '（', '~']);
    if start.starts_with("欠番") || text.ends_with("（欠番）") {
        return Some("unused");
    }
    let noted = [
        "（廃止済み、",
        "（廃止済み：",
        "（廃止済み）",
        "（廃止、",
        "（廃止：",
    ]
    .iter()
    .any(|note| text.contains(note));
    // `この行のうち「…」に関わる部分は廃止`: the rest of the rule stands.
    if text.contains("この行のうち") {
        return None;
    }
    (start.starts_with("廃止済み") || title.contains("廃止済み") || noted).then_some("retired")
}
