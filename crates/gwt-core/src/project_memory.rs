//! What agents learned in a project, as a person reads, corrects and forgets
//! it (SPEC lessons-semantic-search FR-036〜FR-041).
//!
//! The memory log is one Markdown file with one `## ` section for each entry.
//! `memory.add` appends to it and older entries are free text, so a change
//! here touches only the bytes of the one entry it is about.

use std::{cmp::Reverse, collections::HashMap, ops::Range};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The fields `memory.add` writes, in its order. The first two describe the
/// entry; the rest are its text.
const FIELDS: [&str; 5] = ["Type", "Task", "Context", "Learning", "Future Action"];
const ABOUT: [&str; 2] = ["Type", "Task"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemoryPart {
    /// `Context`, `Learning` or `Future Action`; empty for free text.
    pub name: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemoryEntry {
    /// Changes with the content, so a change asked for an entry that was
    /// edited meanwhile finds nothing.
    pub id: String,
    /// `YYYY-MM-DD`, or empty.
    pub date: String,
    pub title: String,
    /// The Issue number of the task that added the entry.
    pub task: Option<u64>,
    pub parts: Vec<MemoryPart>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct MemoryView {
    pub total: usize,
    pub matched: usize,
    pub entries: Vec<MemoryEntry>,
}

/// An entry that was taken out, and the entry it stood before. Handing it back
/// as [`MemoryChange::Restore`] gives the same file again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgottenMemory {
    pub text: String,
    #[serde(default)]
    pub before: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum MemoryChange {
    /// `parts` are the texts of [`MemoryEntry::parts`], in the same order.
    Edit {
        id: String,
        title: String,
        parts: Vec<String>,
    },
    Forget {
        id: String,
    },
    Restore(ForgottenMemory),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedMemory {
    pub content: String,
    pub forgotten: Option<ForgottenMemory>,
}

const GONE: &str =
    "This memory was changed or taken out meanwhile. Look at the list again, then repeat the change.";
const NO_TITLE: &str = "A memory needs a title.";
const EMPTY: &str = "A memory needs some text. To remove it, use Forget.";
const NOT_ONE: &str =
    "A line that starts with \"## \" begins another memory. Start that line with \"### \" instead.";

struct Section {
    range: Range<usize>,
    id: String,
    date: Range<usize>,
    title: Range<usize>,
    task: Option<u64>,
    /// The field name, and where its trimmed text is.
    parts: Vec<(&'static str, Range<usize>)>,
}

/// The newest `limit` entries that hold every word of `query`.
pub fn view(content: &str, query: &str, limit: usize) -> MemoryView {
    let mut entries: Vec<_> = sections(content)
        .iter()
        .map(|section| entry(content, section))
        .collect();
    let total = entries.len();
    let words: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
    entries.retain(|entry| holds(entry, &words));
    let matched = entries.len();
    // The log grows at its end. Entries without a date are the oldest ones.
    entries.reverse();
    entries.sort_by(|a, b| Reverse(&a.date).cmp(&Reverse(&b.date)));
    entries.truncate(limit);
    MemoryView {
        total,
        matched,
        entries,
    }
}

/// The log after `change`, or why it stays as it is.
pub fn apply(content: &str, change: &MemoryChange) -> Result<ChangedMemory, &'static str> {
    let before = sections(content);
    match change {
        MemoryChange::Edit { id, title, parts } => {
            let at = position(&before, id)?;
            let content = edited(content, &before, at, title, parts)?;
            Ok(ChangedMemory {
                content,
                forgotten: None,
            })
        }
        MemoryChange::Forget { id } => {
            let at = position(&before, id)?;
            let range = before[at].range.clone();
            let mut kept = content.to_string();
            kept.replace_range(range.clone(), "");
            // The number behind equal entries counts from the top.
            let next = sections(&kept).into_iter().nth(at);
            Ok(ChangedMemory {
                content: kept,
                forgotten: Some(ForgottenMemory {
                    text: content[range].to_string(),
                    before: next.map(|section| section.id),
                }),
            })
        }
        MemoryChange::Restore(forgotten) => {
            let at = match &forgotten.before {
                Some(id) => position(&before, id).unwrap_or(before.len()),
                None => before.len(),
            };
            let offset = before
                .get(at)
                .map_or(content.len(), |next| next.range.start);
            let mut kept = content[..offset].to_string();
            if !kept.is_empty() && !kept.ends_with('\n') {
                kept.push('\n');
            }
            kept.push_str(&forgotten.text);
            if offset < content.len() && !kept.ends_with('\n') {
                kept.push('\n');
            }
            kept.push_str(&content[offset..]);
            let after = sections(&kept);
            if after.len() != before.len() + 1 || !others_kept(content, &before, &kept, &after, at)
            {
                return Err(NOT_ONE);
            }
            Ok(ChangedMemory {
                content: kept,
                forgotten: None,
            })
        }
    }
}

fn edited(
    content: &str,
    before: &[Section],
    at: usize,
    title: &str,
    parts: &[String],
) -> Result<String, &'static str> {
    let section = &before[at];
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        return Err(NO_TITLE);
    }
    if parts.len() != section.parts.len() {
        return Err(GONE);
    }
    if !parts.is_empty() && parts.iter().all(|part| part.trim().is_empty()) {
        return Err(EMPTY);
    }
    let mut out = content.to_string();
    // From the last part to the first, so the earlier places stay right.
    for ((name, range), text) in section.parts.iter().zip(parts).rev() {
        let text = text.trim();
        let bare = !name.is_empty() && !text.is_empty() && content[..range.start].ends_with(':');
        out.replace_range(
            range.clone(),
            &format!("{}{text}", if bare { " " } else { "" }),
        );
    }
    out.replace_range(section.title.clone(), &title);
    let after = sections(&out);
    if after.len() != before.len()
        || after[at].range.start != section.range.start
        || !others_kept(content, before, &out, &after, at)
    {
        return Err(NOT_ONE);
    }
    Ok(out)
}

/// Whether every entry but the one at `at` reads the same in both.
fn others_kept(old: &str, before: &[Section], new: &str, after: &[Section], at: usize) -> bool {
    let added = after.len() - before.len();
    let text = |content: &str, section: &Section| content[section.range.clone()].trim().to_string();
    let head = (0..at).all(|i| text(old, &before[i]) == text(new, &after[i]));
    let tail = (at + 1 - added..before.len())
        .all(|i| text(old, &before[i]) == text(new, &after[i + added]));
    head && tail
}

fn position(sections: &[Section], id: &str) -> Result<usize, &'static str> {
    sections
        .iter()
        .position(|section| section.id == id)
        .ok_or(GONE)
}

fn entry(content: &str, section: &Section) -> MemoryEntry {
    MemoryEntry {
        id: section.id.clone(),
        date: content[section.date.clone()].to_string(),
        title: content[section.title.clone()].to_string(),
        task: section.task,
        parts: section
            .parts
            .iter()
            .map(|(name, range)| MemoryPart {
                name: name.to_string(),
                text: content[range.clone()].to_string(),
            })
            .collect(),
    }
}

fn holds(entry: &MemoryEntry, words: &[String]) -> bool {
    if words.is_empty() {
        return true;
    }
    let mut text = format!("{} {}", entry.date, entry.title);
    if let Some(task) = entry.task {
        text.push_str(&format!(" #{task}"));
    }
    for part in &entry.parts {
        text.push('\n');
        text.push_str(&part.text);
    }
    let text = text.to_lowercase();
    words.iter().all(|word| text.contains(word))
}

fn sections(content: &str) -> Vec<Section> {
    let mut starts = Vec::new();
    let mut fenced = false;
    let mut offset = 0;
    for line in content.split_inclusive('\n') {
        if let Some(heading) = line.strip_prefix("## ") {
            // A dated heading ends a code block that was never closed.
            if !fenced || !date_of(heading).is_empty() {
                starts.push(offset);
                fenced = false;
            }
        } else if is_fence(line) && !starts.is_empty() {
            fenced = !fenced;
        }
        offset += line.len();
    }
    let mut seen: HashMap<String, usize> = HashMap::new();
    starts
        .iter()
        .enumerate()
        .map(|(at, &start)| {
            let end = starts.get(at + 1).copied().unwrap_or(content.len());
            let mut section = section(content, start..end);
            let same = seen.entry(section.id.clone()).or_default();
            *same += 1;
            if *same > 1 {
                section.id = format!("{}-{same}", section.id);
            }
            section
        })
        .collect()
}

fn section(content: &str, range: Range<usize>) -> Section {
    let raw = &content[range.clone()];
    let heading_end = raw.find('\n').map_or(raw.len(), |at| at + 1);
    let heading = trimmed(raw, "## ".len().min(heading_end)..heading_end);
    let date = date_of(&raw[heading.clone()]);
    let (date, title) = if date.is_empty() {
        (heading.start..heading.start, heading)
    } else {
        let end = heading.start + date.len();
        let separator = raw[end..heading.end]
            .trim_start()
            .trim_start_matches(['—', '-']);
        let title = trimmed(raw, heading.end - separator.len()..heading.end);
        (heading.start..end, title)
    };

    let mut found: Vec<(&'static str, usize, usize)> = Vec::new();
    let mut fenced = false;
    let mut offset = heading_end;
    for line in raw[heading_end..].split_inclusive('\n') {
        if is_fence(line) {
            fenced = !fenced;
        } else if !fenced {
            let field = FIELDS.into_iter().find(|name| {
                line.strip_prefix(name)
                    .is_some_and(|rest| rest.starts_with(':'))
                    && found.iter().all(|(known, ..)| known != name)
            });
            if let Some(name) = field {
                let after = offset + name.len() + 1;
                let space = usize::from(raw[after..].starts_with(' '));
                found.push((name, offset, after + space));
            }
        }
        offset += line.len();
    }
    if !found.iter().any(|(name, ..)| *name == "Learning") {
        found.clear();
    }

    let mut parts = Vec::new();
    let mut task = None;
    let free = trimmed(
        raw,
        heading_end..found.first().map_or(raw.len(), |(_, at, _)| *at),
    );
    if found.is_empty() || !free.is_empty() {
        parts.push(("", free));
    }
    for (at, (name, _, start)) in found.iter().enumerate() {
        let end = found.get(at + 1).map_or(raw.len(), |(_, next, _)| *next);
        let text = trimmed(raw, *start..end);
        if *name == "Task" {
            task = raw[text.clone()].trim_start_matches('#').parse().ok();
        }
        if !ABOUT.contains(name) {
            parts.push((name, text));
        }
    }

    let placed = |part: Range<usize>| part.start + range.start..part.end + range.start;
    let digest = Sha256::digest(raw.trim_end().as_bytes());
    Section {
        id: digest[..8]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
        date: placed(date),
        title: placed(title),
        task,
        parts: parts
            .into_iter()
            .map(|(name, part)| (name, placed(part)))
            .collect(),
        range,
    }
}

/// `range` of `text` without the space around it. A range of only space
/// becomes empty at its start.
fn trimmed(text: &str, range: Range<usize>) -> Range<usize> {
    let inside = &text[range.clone()];
    let start = range.start + (inside.len() - inside.trim_start().len());
    let end = range.start + inside.trim_end().len();
    if start >= end {
        range.start..range.start
    } else {
        start..end
    }
}

fn is_fence(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("```") || line.starts_with("~~~")
}

/// The date a heading begins with, when a dash and a title follow it.
fn date_of(heading: &str) -> &str {
    let heading = heading.trim();
    let Some((date, rest)) = heading.split_once(char::is_whitespace) else {
        return "";
    };
    let shaped = date.len() == 10
        && date.bytes().enumerate().all(|(at, byte)| match at {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        });
    if shaped && rest.trim_start().starts_with(['—', '-']) {
        date
    } else {
        ""
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "# Memory\n\nThe canonical log.\n\
\n## 2026-11-28 — Count PTYs with lsof\n\nType: lesson\nTask: #8241\nContext: Launches failed.\nLearning: The limit was reached,\nnot a permission.\nFuture Action: Run lsof -n /dev/ptmx first.\n\
\n## Old note without a date\n\n### Cause\n\n```sh\n## not a heading\nls\n```\n\nKeep a .bak file.\n\
\n## 2026-12-26 — Dates arrive as numbers\n\nType: workflow\nContext: The test API.\nLearning: Dates are numbers.\nFuture Action: Convert them.\n";

    fn titles(content: &str) -> Vec<String> {
        view(content, "", 100)
            .entries
            .into_iter()
            .map(|entry| entry.title)
            .collect()
    }

    fn id(content: &str, title: &str) -> String {
        let found = view(content, "", 100).entries;
        found.into_iter().find(|e| e.title == title).unwrap().id
    }

    fn part(name: &str, text: &str) -> MemoryPart {
        MemoryPart {
            name: name.into(),
            text: text.into(),
        }
    }

    #[test]
    fn entries_are_read_newest_first_with_their_fields_or_their_free_text() {
        let view = view(LOG, "", 100);
        assert_eq!((view.total, view.matched), (3, 3));
        let [newest, typed, free] = &view.entries[..] else {
            panic!("three entries")
        };
        assert_eq!(newest.title, "Dates arrive as numbers");
        assert_eq!(
            (typed.date.as_str(), typed.title.as_str(), typed.task),
            ("2026-11-28", "Count PTYs with lsof", Some(8241))
        );
        assert_eq!(
            typed.parts,
            [
                part("Context", "Launches failed."),
                part("Learning", "The limit was reached,\nnot a permission."),
                part("Future Action", "Run lsof -n /dev/ptmx first."),
            ]
        );
        assert_eq!((free.date.as_str(), free.task), ("", None));
        assert_eq!(
            free.parts,
            [part(
                "",
                "### Cause\n\n```sh\n## not a heading\nls\n```\n\nKeep a .bak file."
            )]
        );
        assert_eq!(super::view("", "", 100), MemoryView::default());
        assert_eq!(super::view("# Memory\n\nNothing yet.\n", "", 100).total, 0);
    }

    #[test]
    fn words_and_a_limit_narrow_the_list_and_the_counts_stay_true() {
        let found = view(LOG, "PTYS lsof", 100);
        assert_eq!((found.total, found.matched, found.entries.len()), (3, 1, 1));
        assert_eq!(view(LOG, "#8241", 100).matched, 1);
        assert_eq!(view(LOG, "lsof numbers", 100).matched, 0);
        let first = view(LOG, "", 1);
        assert_eq!((first.matched, first.entries.len()), (3, 1));
    }

    #[test]
    fn an_edit_changes_only_the_words_that_were_changed() {
        let edit = |title: &str, parts: &[&str]| MemoryChange::Edit {
            id: id(LOG, "Count PTYs with lsof"),
            title: title.into(),
            parts: parts.iter().map(|text| text.to_string()).collect(),
        };
        let same = edit(
            "Count PTYs with lsof",
            &[
                "Launches failed.",
                "The limit was reached,\nnot a permission.",
                "Run lsof -n /dev/ptmx first.",
            ],
        );
        assert_eq!(apply(LOG, &same).unwrap().content, LOG);

        let changed = edit(
            " Count PTYs\nfirst ",
            &["", "The limit was reached.", "Count."],
        );
        let changed = apply(LOG, &changed).unwrap().content;
        assert_eq!(
            changed,
            LOG.replace("Count PTYs with lsof", "Count PTYs first")
                .replace("Context: Launches failed.", "Context: ")
                .replace("reached,\nnot a permission.", "reached.")
                .replace("Run lsof -n /dev/ptmx first.", "Count.")
        );
        // A field that was emptied can be filled again.
        let refill = MemoryChange::Edit {
            id: id(&changed, "Count PTYs first"),
            title: "Count PTYs first".into(),
            parts: vec!["Again.".into(), "A.".into(), "B.".into()],
        };
        let refilled = apply(&changed, &refill).unwrap().content;
        assert!(refilled.contains("Context: Again.\nLearning: A.\nFuture Action: B.\n"));
    }

    #[test]
    fn an_edit_that_would_lose_or_split_an_entry_is_refused() {
        let edit = |id: String, title: &str, parts: &[&str]| {
            let parts = parts.iter().map(|text| text.to_string()).collect();
            let title = title.into();
            apply(LOG, &MemoryChange::Edit { id, title, parts })
        };
        let free = || id(LOG, "Old note without a date");
        assert_eq!(edit(free(), "  ", &["Text."]), Err(NO_TITLE));
        assert_eq!(edit(free(), "Old", &[" \n"]), Err(EMPTY));
        assert_eq!(edit(free(), "Old", &["One\n## Two\n"]), Err(NOT_ONE));
        assert_eq!(edit(free(), "Old", &["One", "Two"]), Err(GONE));
        assert_eq!(edit("gone".into(), "Old", &["One"]), Err(GONE));
    }

    #[test]
    fn a_forgotten_entry_leaves_the_rest_and_comes_back_to_its_place() {
        for title in [
            "Count PTYs with lsof",
            "Old note without a date",
            "Dates arrive as numbers",
        ] {
            let forget = MemoryChange::Forget { id: id(LOG, title) };
            let gone = apply(LOG, &forget).unwrap();
            assert!(!titles(&gone.content).contains(&title.to_string()));
            assert_eq!(view(&gone.content, "", 100).total, 2);
            assert!(gone.content.starts_with("# Memory\n\nThe canonical log.\n"));
            assert_eq!(apply(&gone.content, &forget), Err(GONE), "only once");
            let back = MemoryChange::Restore(gone.forgotten.unwrap());
            assert_eq!(apply(&gone.content, &back).unwrap().content, LOG);
        }
    }

    #[test]
    fn a_restored_entry_goes_to_the_end_when_its_neighbour_is_gone() {
        let entry = |text: &str| {
            MemoryChange::Restore(ForgottenMemory {
                text: text.into(),
                before: Some("gone".into()),
            })
        };
        let back = apply("# Memory", &entry("## One\n\nText."))
            .unwrap()
            .content;
        assert_eq!(back, "# Memory\n## One\n\nText.");
        assert_eq!(apply(LOG, &entry("No heading.")), Err(NOT_ONE));
        assert_eq!(apply(LOG, &entry("## One\n\n## Two\n")), Err(NOT_ONE));
    }

    #[test]
    fn equal_entries_are_forgotten_one_at_a_time() {
        let twice = "## 2026-12-01 — Same\n\nText.\n\n## 2026-12-01 — Same\n\nText.\n";
        let entries = view(twice, "", 100).entries;
        assert_ne!(entries[0].id, entries[1].id);
        let forget = MemoryChange::Forget {
            id: entries[0].id.clone(),
        };
        assert_eq!(
            view(&apply(twice, &forget).unwrap().content, "", 9).total,
            1
        );
    }

    #[test]
    fn a_code_block_that_never_closes_ends_at_the_next_dated_entry() {
        let open = "## 2026-12-01 — One\n\n```\nls\n\n## 2026-12-02 — Two\n\nText.\n";
        assert_eq!(titles(open), ["Two", "One"]);
        let windows = "## 2026-12-01 - One\r\n\r\nLearning: A.\r\nFuture Action:B.\r\n";
        let entry = &view(windows, "", 1).entries[0];
        assert_eq!((entry.title.as_str(), entry.parts.len()), ("One", 2));
        assert_eq!(entry.parts[1].text, "B.");
    }
}
